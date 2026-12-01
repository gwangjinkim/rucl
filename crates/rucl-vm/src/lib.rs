//! `rucl-vm`: ANSI Common Lisp Evaluators, All 25 Special Operators,
//! Lexical Closures, Dynamic (`special`) Variables, Multiple Return Values (`VALUES`),
//! Public-Domain/BSD Bootstrap Stdlib, Structured Agent Condition/Restart Protocol,
//! and Speculative `fork-world` Sandboxing.

use rucl_core::{BigInt, Heap, HeapSnapshot, SpecializedVector, SymbolId, Tag, Value};
use rucl_reader::{ReadEvalContext, Reader};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

pub mod ansi_symbols;
pub mod asdf;
pub mod bootstrap;
pub mod bytecode;
pub mod compiler_opt;
pub mod debug;
pub mod debug_info;
pub mod ecosystem_intrinsics;
pub mod fasl;
pub mod gc;
pub mod loop_expander;
pub mod os_compat;
pub mod quicklisp;
pub mod sbcl;
pub mod threads;
pub mod timeline;
use os_compat::{OsCompatIds, OsRuntimeState};
pub use sbcl::FfiRegistry;
use threads::{CachedCoreImage, OsSyncRegistry, PortableValue, ProfilerState};
pub use bytecode::{BytecodeChunk, Op};
pub use compiler_opt::{DeclaredFtype, InferredType, OptimizationNote, OptimizePolicy};
pub use debug::{
    Breakpoint, DEBUG_FLAG_BREAKPOINTS, DEBUG_FLAG_HOOK, DEBUG_FLAG_ON_ERROR, DEBUG_FLAG_PROFILE,
    DEBUG_FLAG_RECORD, DEBUG_FLAG_STEP, DEBUG_FLAG_STICKERS, DEBUG_FLAG_TRACE, DebugAction,
    DebugBcStack, DebugFrameInfo, DebugLocalVar, DebugRestartInfo, DebuggerFrontend, InspectField,
    InspectObject, LiveFrame, StepAction, StepState, StickerRecord, TraceConfig, TraceEvent,
};
pub use debug_info::{DebugInfo, LocalVarDebug, SourceFile, SourceSpan, SourceTable, XrefIndex};
pub use timeline::{
    ReplayComparison, TimelineCursorView, TimelineEvent, TimelineEventKind, TimelineManager,
    TimelineRunResult, TimelineSummary, VmSnapshot, VmWorldDiff,
};

/// A mutable lexical binding cell so closures can mutate captured variables (`setq`)
/// with indefinite extent, as mandated by ANSI Common Lisp!
#[derive(Clone, Debug, Default)]
pub struct LexicalEnv {
    vars: Vec<(SymbolId, Rc<RefCell<Value>>)>,
    funcs: Vec<(SymbolId, Value)>,
    symbol_macros: Vec<(SymbolId, Value)>,
    local_specials: Vec<(SymbolId, usize)>,
}

impl LexicalEnv {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push_local_special(&mut self, sym: SymbolId, vars_threshold: usize) {
        self.local_specials.push((sym, vars_threshold));
    }

    pub fn is_locally_special(&self, sym: SymbolId) -> bool {
        let Some((_, threshold)) = self.local_specials.iter().rev().find(|(s, _)| *s == sym) else {
            return false;
        };
        let latest_var_idx = self.vars.iter().rposition(|(s, _)| *s == sym);
        match latest_var_idx {
            None => true,
            Some(idx) => *threshold > idx,
        }
    }

    pub fn is_binding_special(&self, sym: SymbolId) -> bool {
        self.local_specials
            .iter()
            .rev()
            .any(|(s, threshold)| *s == sym && *threshold == usize::MAX)
    }

    pub fn finalize_binding_specials(&mut self, from_len: usize, new_threshold: usize) {
        for (_, threshold) in &mut self.local_specials[from_len..] {
            if *threshold == usize::MAX {
                *threshold = new_threshold;
            }
        }
    }

    pub fn bind_var(&mut self, sym: SymbolId, val: Value) {
        self.vars.push((sym, Rc::new(RefCell::new(val))));
    }

    pub fn bind_var_rc(&mut self, sym: SymbolId, cell: Rc<RefCell<Value>>) {
        self.vars.push((sym, cell));
    }

    pub fn lookup_var(&self, sym: SymbolId) -> Option<Value> {
        for (s, cell) in self.vars.iter().rev() {
            if *s == sym {
                return Some(*cell.borrow());
            }
        }
        None
    }

    pub(crate) fn lookup_var_cell(&self, sym: SymbolId) -> Option<&Rc<RefCell<Value>>> {
        for (s, cell) in self.vars.iter().rev() {
            if *s == sym {
                return Some(cell);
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

    pub(crate) fn var_entries(&self) -> &[(SymbolId, Rc<RefCell<Value>>)] {
        &self.vars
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

#[derive(Clone, Debug)]
pub struct OptionalParam {
    pub pattern: ParamPattern,
    pub default: Value,
    pub supplied_p: Option<SymbolId>,
}

#[derive(Clone, Debug)]
pub struct KeyParam {
    pub keyword: SymbolId,
    pub pattern: ParamPattern,
    pub default: Value,
    pub supplied_p: Option<SymbolId>,
}

#[derive(Clone, Debug, Default)]
pub struct LambdaList {
    pub whole: Option<SymbolId>,
    pub environment: Option<SymbolId>,
    pub required: Vec<ParamPattern>,
    pub optional: Vec<OptionalParam>,
    pub rest: Option<ParamPattern>,
    pub keys: Vec<KeyParam>,
    pub has_keys: bool,
    pub allow_other_keys: bool,
    pub aux: Vec<(SymbolId, Value)>,
}

impl LambdaList {
    /// True when invoking this lambda list binds no parameters, `&whole`/`&env`, or `&aux` vars.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.whole.is_none()
            && self.environment.is_none()
            && self.required.is_empty()
            && self.optional.is_empty()
            && self.rest.is_none()
            && !self.has_keys
            && self.keys.is_empty()
            && !self.allow_other_keys
            && self.aux.is_empty()
    }
}

#[derive(Clone, Debug)]
pub struct Closure {
    pub name: Option<SymbolId>,
    pub params: Rc<LambdaList>,
    pub body: Rc<Vec<Value>>,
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
    /// First-class singleton `CLASS` (`STANDARD-CLASS` / `BUILT-IN-CLASS` / `STRUCTURE-CLASS`) object.
    pub class_object: Value,
    /// Topological Class Precedence List (CPL), starting with `self.id`, followed by superclasses.
    pub cpl: Vec<rucl_core::ClassId>,
    /// `(slot_sym, initarg_kw_opt, initform_val)`
    pub slots: Vec<(SymbolId, Option<SymbolId>, Value)>,
    /// All `:initarg` keywords per slot (left-to-right lookup across slot & inherited initargs).
    pub slot_initargs: Vec<Vec<SymbolId>>,
    /// `Some(owner_cid)` when slot has `:allocation :class`; `None` for `:allocation :instance`.
    pub slot_class_owner: Vec<Option<rucl_core::ClassId>>,
    /// Shared storage for `:allocation :class` slots owned directly by this class.
    pub class_slot_values: HashMap<SymbolId, Value>,
    /// Lazy `:initform` zero-arg closures (evaluated on `make-instance` / condition signaling).
    pub slot_initfuncs: Vec<Option<Value>>,
    /// Unevaluated slot initform expressions for `defstruct` fresh per-call evaluation & `:include`.
    pub struct_initforms: Vec<Value>,
    /// Per-slot read-only flags (`defstruct` `:read-only t`).
    pub read_only_slots: Vec<bool>,
    /// Class/condition `(:default-initargs key thunk ...)` inherited across CPL.
    pub default_initargs: Vec<(SymbolId, Value)>,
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
    pub custom_qualifier: Option<SymbolId>,
    pub specializers: Vec<Option<rucl_core::ClassId>>,
    pub eql_specializers: Vec<Option<Value>>,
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
    OperatorCombination {
        operator: SymbolId,
        methods: Vec<Value>,
    },
}

/// Cached effective dispatch plan for a CLOS Generic Function.
#[derive(Clone, Debug)]
pub enum CachedDispatch {
    SinglePrimary(Value),
    Steps(Rc<[NextMethodStep]>),
}

#[derive(Clone, Debug)]
pub struct EffectiveMethodCacheEntry {
    pub key: [u32; 4],
    pub key_len: u8,
    pub plan: CachedDispatch,
}

/// CLOS Generic Function with fast inline `ClassId` method cache!
#[derive(Clone, Debug)]
pub struct GenericFunction {
    pub name: SymbolId,
    pub methods: Vec<MethodEntry>,
    pub max_spec_len: u8,
    pub has_eql_specializers: bool,
    pub method_combination: Option<(SymbolId, bool)>,
    pub dispatch_cache: Vec<EffectiveMethodCacheEntry>,
    pub gf_epoch: u64,
}

pub type BuiltinFn = fn(&mut Vm, &[Value]) -> Result<Value, ControlSignal>;
pub(crate) type BcFrame = (Option<u32>, usize, usize, Option<u32>);
pub(crate) type BcStackPair = (Vec<Value>, Vec<BcFrame>);

/// Native zero-AST-overhead combinator closure (`Function` kind `4`).
#[derive(Clone, Debug)]
pub enum NativeClosure {
    Curry1 {
        func: Value,
        arg: Value,
    },
    Curry {
        func: Value,
        fixed: Rc<[Value]>,
    },
    RCurry1 {
        func: Value,
        arg: Value,
    },
    RCurry {
        func: Value,
        fixed: Rc<[Value]>,
    },
    Compose2 {
        outer: Value,
        inner: Value,
    },
    Compose {
        funcs: Rc<[Value]>,
    },
    Conjoin2 {
        p1: Value,
        p2: Value,
    },
    Conjoin {
        preds: Rc<[Value]>,
    },
    Disjoin2 {
        p1: Value,
        p2: Value,
    },
    Disjoin {
        preds: Rc<[Value]>,
    },
    ModifyMacro {
        fn_sym: SymbolId,
        params: Rc<LambdaList>,
    },
    CompilerMacro {
        inner: Value,
    },
    ShortDefsetf {
        update_fn: Value,
    },
    LongDefsetf {
        op_sym: SymbolId,
        params: Rc<LambdaList>,
        store_syms: Vec<SymbolId>,
        body: Rc<[Value]>,
        env: LexicalEnv,
    },
    Constantly {
        val: Value,
    },
    UnimplementedAnsi(SymbolId),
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
    /// `(invoke-restart restart &rest args)` unwinding to `restart-case` / `with-simple-restart`
    InvokeRestart { restart_id: u64, args: Vec<Value> },
    /// Debugger command: immediately return value(s) from a specific suspended stack frame.
    DebugReturn {
        frame_id: u64,
        value: Value,
        multiple_values: Vec<Value>,
    },
    /// Debugger command: restart a specific suspended stack frame (optionally with edited args).
    DebugRestart {
        frame_id: u64,
        new_args: Option<Vec<Value>>,
    },
    /// Debugger command: abort back to debugger `target_level` (0 = top-level REPL).
    DebugAbort { target_level: u32 },
    /// Deterministic time-travel replay pause at `record_stop_at_step`.
    TimeTravelPause,
    /// Structured ANSI Condition with machine-readable Restarts for AI agents!
    Condition(ConditionReport),
}

#[derive(Clone, Debug)]
pub struct ActiveHandler {
    pub type_spec: Value,
    pub func: Value,
    /// True for `HANDLER-CASE` / `IGNORE-ERRORS` sentinels so `invoke_dynamic_handlers`
    /// stops searching outer `HANDLER-BIND` frames and unwinds directly to the matching
    /// `HANDLER-CASE` / `IGNORE-ERRORS` form (ANSI CL §9.1.4).
    pub is_handler_case: bool,
}

#[derive(Clone, Debug)]
pub struct ActiveRestart {
    pub id: u64,
    pub name: Option<SymbolId>,
    pub report: String,
    pub unwinds: bool,
    pub func: Value,
    pub test_fn: Option<Value>,
    pub associated_conditions: Vec<Value>,
}

/// Machine-readable ANSI Common Lisp Condition & Restart payload.
/// Serializes directly to JSON for AI Coding Agents over MCP or `--agent-mode`!
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConditionReport {
    pub condition_type: String,
    pub message: String,
    pub form: String,
    pub restarts: Vec<RestartOption>,
    pub instance: Value,
    pub handlers_invoked: bool,
    pub datum_raw: u64,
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
            Self::InvokeRestart { restart_id, .. } => {
                write!(f, "Unhandled INVOKE-RESTART ({restart_id})")
            }
            Self::DebugReturn { frame_id, .. } => {
                write!(f, "Unhandled DebugReturn ({frame_id})")
            }
            Self::DebugRestart { frame_id, .. } => {
                write!(f, "Unhandled DebugRestart ({frame_id})")
            }
            Self::DebugAbort { target_level } => {
                write!(f, "Debugger aborted to level {target_level}")
            }
            Self::TimeTravelPause => write!(f, "Time-travel replay paused"),
            Self::Condition(c) => write!(f, "{}: {}", c.condition_type, c.message),
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum DoSymbolsMode {
    Package,
    External,
    All,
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
    DefineSymbolMacro,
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
    HandlerBind,
    IgnoreErrors,
    RestartCase,
    RestartBind,
    WithSimpleRestart,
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
    Typecase { exhaustive: bool },
    Deftype,
    DefineSetfExpander,
    Defsetf,
    DefineModifyMacro,
    DefineCompilerMacro,
    DefineConstant,
    DestructuringBind,
    Defpackage,
    InPackage,
    Assert,
    DoSymbols { mode: DoSymbolsMode },
    Declaim,
    Trace,
    Untrace,
    Step,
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
        "DEFINE-SYMBOL-MACRO" => SpecialOp::DefineSymbolMacro,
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
        "HANDLER-BIND" => SpecialOp::HandlerBind,
        "IGNORE-ERRORS" => SpecialOp::IgnoreErrors,
        "RESTART-CASE" => SpecialOp::RestartCase,
        "RESTART-BIND" => SpecialOp::RestartBind,
        "WITH-SIMPLE-RESTART" => SpecialOp::WithSimpleRestart,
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
        "TYPECASE" => SpecialOp::Typecase { exhaustive: false },
        "ETYPECASE" | "CTYPECASE" => SpecialOp::Typecase { exhaustive: true },
        "DEFTYPE" => SpecialOp::Deftype,
        "DEFINE-SETF-EXPANDER" => SpecialOp::DefineSetfExpander,
        "DEFSETF" => SpecialOp::Defsetf,
        "DEFINE-MODIFY-MACRO" => SpecialOp::DefineModifyMacro,
        "DEFINE-COMPILER-MACRO" => SpecialOp::DefineCompilerMacro,
        "DEFINE-CONSTANT" => SpecialOp::DefineConstant,
        "DESTRUCTURING-BIND" => SpecialOp::DestructuringBind,
        "DEFPACKAGE" => SpecialOp::Defpackage,
        "IN-PACKAGE" => SpecialOp::InPackage,
        "ASSERT" => SpecialOp::Assert,
        "DO-SYMBOLS" => SpecialOp::DoSymbols {
            mode: DoSymbolsMode::Package,
        },
        "DO-EXTERNAL-SYMBOLS" => SpecialOp::DoSymbols {
            mode: DoSymbolsMode::External,
        },
        "DO-ALL-SYMBOLS" => SpecialOp::DoSymbols {
            mode: DoSymbolsMode::All,
        },
        "DECLAIM" => SpecialOp::Declaim,
        "TRACE" => SpecialOp::Trace,
        "UNTRACE" => SpecialOp::Untrace,
        "STEP" => SpecialOp::Step,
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

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum FormatEscape {
    None,
    Up,
    UpColon,
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum PrintLimitOverride {
    #[default]
    Inherit,
    Unlimited,
    Bounded(usize),
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum ArrayDetail {
    Full,
    Summary,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum CircleMode {
    Off,
    Detect,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum RadixMode {
    Omit,
    Show,
}

type IntSet = Vec<(Option<BigInt>, Option<BigInt>)>;
type ArrayClause = (bool, &'static str, Option<Vec<Option<usize>>>);

struct PrintContext<'a> {
    escape: bool,
    base: u32,
    radix_mode: RadixMode,
    print_case: &'a str,
    gensym: bool,
    level: Option<usize>,
    length: Option<usize>,
    circle_mode: CircleMode,
    array_detail: ArrayDetail,
    shared_counts: HashMap<u64, u32>,
    assigned_labels: HashMap<u64, usize>,
    next_label: usize,
    active: Vec<u64>,
}

#[derive(Default)]
pub(crate) struct WriteKwargs {
    pub stream: Option<Value>,
    pub escape: Option<bool>,
    pub readably: Option<bool>,
    pub base: Option<u32>,
    pub radix: Option<bool>,
    pub case: Option<String>,
    pub gensym: Option<bool>,
    pub level: PrintLimitOverride,
    pub length: PrintLimitOverride,
    pub circle: Option<bool>,
    pub array: Option<bool>,
}

pub(crate) type SetfExpansion = (Vec<Value>, Vec<Value>, Vec<Value>, Value, Value);

/// The RUCL Virtual Machine & Compiler Environment.
#[derive(Clone)]
pub struct Vm {
    pub heap: Heap,
    pub closures: Vec<Closure>,
    pub bytecode_chunks: Vec<BytecodeChunk>,
    pub builtins: Vec<(&'static str, BuiltinFn)>,
    pub classes: Vec<ClassMeta>,
    pub class_by_name: HashMap<SymbolId, rucl_core::ClassId>,
    /// Map from `class_object` instance index -> represented `ClassId`.
    pub class_id_by_object: HashMap<u32, rucl_core::ClassId>,
    pub generics: Vec<GenericFunction>,
    pub accessor_slots: HashMap<SymbolId, SymbolId>,
    /// User-defined `DEFTYPE` expanders keyed by type symbol.
    pub deftypes: HashMap<SymbolId, Value>,
    /// `(DEFUN (SETF name) ...)` function bindings keyed by base symbol.
    pub setf_functions: HashMap<SymbolId, Value>,
    /// `DEFINE-SETF-EXPANDER` / `DEFSETF` expanders keyed by accessor symbol.
    pub setf_expanders: HashMap<SymbolId, Value>,
    /// `DEFINE-COMPILER-MACRO` functions keyed by `(is_setf, symbol)`.
    pub compiler_macros: HashMap<(bool, SymbolId), Value>,
    /// Global `(DECLAIM (FTYPE ...))` function type declarations.
    pub declared_ftypes: HashMap<SymbolId, DeclaredFtype>,
    /// Global `(DECLAIM (INLINE/NOTINLINE ...))` flags (`true` = inline, `false` = notinline).
    pub inline_hints: HashMap<SymbolId, bool>,
    /// Latest AST closure index recorded for top-level `DEFUN`s eligible for global inlining.
    pub inline_source_closures: HashMap<SymbolId, u32>,
    /// Global `(PROCLAIM/DECLAIM (OPTIMIZE ...))` qualities.
    pub global_optimize: OptimizePolicy,
    /// Emit optimization notes even when `(optimize (speed 3))` is not explicitly declared.
    pub explain_opt: bool,
    /// Optimization notes from the most recently analyzed function.
    pub last_opt_notes: Vec<OptimizationNote>,
    /// Per-function optimization notes recorded on bytecode compilation.
    pub fn_opt_notes: HashMap<SymbolId, Vec<OptimizationNote>>,
    /// `DOCUMENTATION` strings keyed by `(kind_tag, symbol_or_pkg_id)`.
    pub docstrings: HashMap<(u64, u32), String>,
    /// Canonical `PACKAGE`, `PATHNAME`, and `LOGICAL-PATHNAME` CLOS class IDs and caches.
    pub package_class_id: rucl_core::ClassId,
    pub pathname_cid: rucl_core::ClassId,
    pub logical_pathname_cid: rucl_core::ClassId,
    pub logical_hosts: HashMap<String, Vec<(String, String)>>,
    pub builtin_macro_stub: Value,
    pub package_values: Vec<Value>,
    star_package_sym: Option<SymbolId>,
    pub next_method_stack: Vec<(Vec<Value>, Vec<NextMethodStep>)>,
    /// User-defined reader macro character table (`set-macro-character`).
    pub reader_macros: HashMap<char, Value>,
    /// User-defined dispatch reader macro character table (`set-dispatch-macro-character`).
    pub dispatch_reader_macros: HashMap<(char, char), Value>,
    /// Multiple return values buffer (`(values a b c)`).
    pub multiple_values: Vec<Value>,
    /// Active dynamic restarts (`restart-case` / `with-simple-restart`).
    pub active_restarts: Vec<RestartOption>,
    /// Active dynamic restart stack with invocation targets (`restart-case`, `restart-bind`, `with-simple-restart`).
    pub restart_stack: Vec<ActiveRestart>,
    /// Floor into `restart_stack` when `restart-case` wraps a direct `signal`/`error`/`cerror`/`warn`.
    pub(crate) pending_restart_assoc: Option<usize>,
    /// Active dynamic condition handlers (`handler-bind`).
    pub handler_stack: Vec<ActiveHandler>,
    next_restart_id: u64,
    eval_depth: usize,
    pub restart_class_id: rucl_core::ClassId,
    pub(crate) asdf_systems: HashMap<String, asdf::AsdfSystemDef>,
    pub(crate) asdf_loaded: std::collections::HashSet<String>,
    pub(crate) asdf_loading: std::collections::HashSet<String>,
    pub(crate) asdf_current_dir: Option<std::path::PathBuf>,
    pub(crate) asdf_central_registry_sym: Option<SymbolId>,
    pub asdf_fasl_cache_dir: Option<std::path::PathBuf>,
    pub(crate) compile_warnings: Vec<String>,
    pub(crate) compilation_unit_depth: u32,
    pub(crate) deferred_undef_syms: Vec<SymbolId>,
    pub(crate) base_pkg_count: usize,
    pub(crate) base_sym_count: usize,
    pub(crate) base_bc_count: usize,
    pub(crate) base_closure_count: usize,
    pub(crate) base_class_count: usize,
    pub(crate) base_generic_count: usize,
    pub(crate) base_generic_method_counts: Vec<usize>,
    pub(crate) base_deftype_syms: std::collections::HashSet<SymbolId>,
    /// Native C shared-library FFI handles and tracked 8-byte-aligned foreign heap.
    pub(crate) native_ffi: Rc<RefCell<rucl_jit::ffi::NativeFfiState>>,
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
    /// Cached `:ALLOW-OTHER-KEYS` keyword symbol `Value` for fast `&key` validation.
    kw_allow_other_keys: Value,
    /// Packages whose pre-registered native Rust intrinsics (`kind == 1`) should not be shadowed by slow Lisp `DEFUN`s.
    pub accelerated_pkgs: Vec<rucl_core::PackageId>,
    /// Native combinator closures (`CURRY`, `RCURRY`, `COMPOSE`), indexed by `Function` kind `4`.
    pub native_closures: Vec<NativeClosure>,
    pub(crate) jit_native_closures: Vec<rucl_jit::JitNativeClosure>,
    /// Cached `:SB-THREAD` keyword and `"anonymous-thread"` string for zero-alloc thread creation.
    cached_anon_thread_name: Option<Value>,
    cached_thread_tag: Option<Value>,
    /// Recycled Tier-1 VM `(stack, frames)` pairs to eliminate `Vec` heap allocation per call.
    pub(crate) bc_stack_pool: Vec<BcStackPair>,
    /// Active `CATCH` tags on the dynamic stack so `THROW` to a missing tag signals `CONTROL-ERROR`.
    active_catch_tags: Vec<Value>,
    /// Active `TAGBODY` tags on the dynamic stack so `GO` to a missing tag signals `CONTROL-ERROR`.
    active_go_tags: Vec<Value>,
    /// Flat internal-entry address table (`chunk_idx -> internal_entry`) for JIT `CallExtern`.
    pub(crate) jit_entries: Vec<usize>,
    /// Packed `(min_arity | (max_arity << 16))` per chunk for native ARM64 `CallIndirect` guards (`0` = host fallback).
    pub(crate) jit_arities: Vec<u32>,
    /// Flat `Closure -> Option<bc_idx>` (`u32::MAX` if None) map for native ARM64 `CallIndirect`.
    pub(crate) jit_closure_bcs: Vec<u32>,
    /// Packed `(offset << 32) | len` per closure into `jit_closure_upval_data`.
    pub(crate) jit_closure_upval_meta: Vec<u64>,
    /// Concatenated `Closure::upval_cells` indices exposed to native ARM64 `GetUpval`/`SetUpval`.
    pub(crate) jit_closure_upval_data: Vec<u32>,
    /// Mutable captured lexical binding cells indexed by `BytecodeChunk` upvalues (`Op::BoxLocal`/`GetCellLocal`/`GetUpval`).
    pub(crate) lexical_cells: Vec<Value>,
    /// Bridged `LexicalEnv` cells shared between Tier-0 AST and Tier-1 bytecode closures.
    pub(crate) env_cell_bridges: HashMap<u32, Rc<RefCell<Value>>>,
    /// Deduplication map from `Rc::as_ptr` to `Vm::lexical_cells` index.
    pub(crate) rc_to_cell_id: HashMap<usize, u32>,
    /// Active `(sym, saved_val)` stack for dynamic bindings inside Tier-2 JIT frames.
    pub(crate) jit_dyn_saves: Vec<(SymbolId, Value)>,
    /// Pending `ControlSignal` recorded by a failing `JitHost::host_call`.
    pub(crate) jit_last_signal: Option<ControlSignal>,
    /// Short-lived MV stash bridging `BIND_MV_STASH` -> `BIND_MV_SLOT` inside a JIT frame.
    pub(crate) jit_mv_stash: Vec<Value>,
    /// Short-lived second-return stash bridging `PUSH_MV` / `SET_SUBSEQ` -> `TAKE_MV_PAIR`.
    pub(crate) jit_mv_pair_stash: Value,
    /// Incremental flat vector/string descriptor cache mirrored for Tier-2 ARM64 JIT.
    pub(crate) jit_vec_descs: Vec<rucl_jit::JitVecDesc>,
    /// Incremental flat vector fill-pointer cache mirrored for Tier-2 ARM64 JIT.
    pub(crate) jit_vec_fps: Vec<i32>,
    /// Incremental flat CLOS/struct instance descriptor cache mirrored for Tier-2 ARM64 JIT.
    pub(crate) jit_inst_descs: Vec<rucl_jit::JitInstDesc>,
    pub(crate) jit_ht_descs: Vec<rucl_jit::JitHtDesc>,
    pub(crate) global_symbol_macros: HashMap<SymbolId, Value>,
    /// Reusable entry buffer for `CL:MAPHASH` to avoid heap allocations per call.
    pub(crate) maphash_scratch: Vec<(Value, Value)>,
    /// Direct struct accessor metadata: `acc_sym -> (ClassId, slot_idx, read_only)`.
    pub(crate) struct_accessors: HashMap<SymbolId, (rucl_core::ClassId, u16, bool)>,
    /// Direct struct predicate metadata: `pred_sym -> ClassId.0`.
    pub(crate) struct_predicates: HashMap<SymbolId, u32>,
    /// Open/closed mode for string-backed streams (`1` = input, `2` = output, `3` = closed).
    pub(crate) string_stream_modes: HashMap<u32, u8>,
    /// File-backed stream metadata (`stream_idx -> (resolved_path, write_on_close)`).
    pub(crate) file_streams: HashMap<u32, (std::path::PathBuf, bool)>,
    /// Binary file stream element type `(signed, width_bits)` keyed by stream vector index.
    pub(crate) file_stream_elem_types: HashMap<u32, (bool, u32)>,
    /// File streams with unflushed in-memory writes (needed for `:DIRECTION :IO` `FILE-POSITION`).
    pub(crate) file_stream_dirty: std::collections::HashSet<u32>,
    /// Original pathname designator passed to `OPEN` / `WITH-OPEN-FILE` (`stream_idx -> Pathname Value`).
    pub(crate) file_stream_pathnames: HashMap<u32, Value>,
    /// Explicitly closed compound/other stream values (`Value.0`).
    pub(crate) closed_streams: std::collections::HashSet<u64>,
    /// Runtime `CHANGE-CLASS` overrides mapping `instance_idx -> new ClassId`.
    pub(crate) changed_instance_classes: HashMap<u32, rucl_core::ClassId>,
    /// Source file & cons-span side-table + macro expansion provenance.
    pub source_table: SourceTable,
    /// Workspace-wide definition-source & cross-reference index (`SB-INTROSPECT`).
    pub xref: XrefIndex,
    /// Built-in `SB-EXT:WEAK-POINTER` class ID for Major GC weak-reference clearing.
    pub weak_pointer_cid: rucl_core::ClassId,
    /// Registered finalizer callbacks `(target_val, zero_arg_fn)`.
    pub finalizers: Vec<(Value, Value)>,
    /// Builtin index of `SB-EXT:GC` so Tier-1 VM and Tier-0 eval root live stacks/envs on GC.
    pub(crate) gc_builtin_idx: u32,
    /// Live Tier-1 bytecode operand stacks temporarily rooted during `SB-EXT:GC`.
    pub(crate) active_bc_stacks: Vec<Vec<Value>>,
    /// Live Tier-0 lexical binding cells rooted during `SB-EXT:GC`.
    pub(crate) tier0_root_cells: Vec<Rc<RefCell<Value>>>,
    /// Live Tier-0 AST forms currently evaluating (rooted during `SB-EXT:GC`).
    pub(crate) tier0_root_vals: Vec<Value>,
    /// Active native Tier-2 JIT call nesting depth.
    pub(crate) in_jit_depth: u32,
    /// Adaptive old-gen cons watermark for automatic Major GC at top-level safe points.
    pub(crate) next_major_gc_threshold: usize,
    /// Bitmask of active debugger hooks (`DEBUG_FLAG_*`); zero on hot paths for zero overhead.
    pub debug_flags: u32,
    /// Optional interactive debugger frontend (REPL, Slynk, test driver); cloned per level for re-entrancy.
    pub debugger_frontend: Option<Rc<dyn DebuggerFrontend>>,
    /// Current debugger recursion nesting level (`0` = not suspended in debugger).
    pub debug_level: u32,
    pub(crate) next_debug_frame_id: u64,
    /// Unified live dynamic call stack recorded when `debug_flags != 0`.
    pub(crate) live_frames: Vec<LiveFrame>,
    /// Stashed Tier-1 bytecode execution stacks when calling out or suspended under `debug_flags != 0`.
    pub(crate) debug_bc_stacks: Vec<DebugBcStack>,
    /// Condition types currently guarded by enclosing `HANDLER-CASE` / `IGNORE-ERRORS`.
    pub(crate) active_handler_case_types: Vec<Value>,
    /// Guard flag preventing duplicate debugger entry while unwinding an unhandled condition.
    pub(crate) debug_unwinding: bool,
    /// Traced functions (`TRACE` / `UNTRACE`).
    pub traced_functions: HashMap<SymbolId, TraceConfig>,
    /// Recorded call/return events for `RUCL-DEBUG:TRACE-HISTORY`.
    pub trace_history: Vec<TraceEvent>,
    pub(crate) trace_depth: usize,
    pub(crate) next_trace_id: u64,
    /// Interactive `STEP` state.
    pub step_state: StepState,
    /// Function breakpoints.
    pub breakpoints: Vec<Breakpoint>,
    pub(crate) next_breakpoint_id: u64,
    /// Recorded SLY-style expression stickers (`RUCL-DEBUG:STICK`).
    pub stickers: Vec<StickerRecord>,
    pub(crate) next_sticker_id: u64,
    /// Numbered object presentations `#v1`, `#v2`, ...
    pub presentations: Vec<Value>,
    /// Cached `SB-DEBUG:*DEBUG-CONDITION*` symbol ID.
    pub(crate) sb_debug_cond_sym: Option<SymbolId>,
    /// World snapshots, deterministic execution timeline, and speculative branches.
    pub timeline_state: TimelineManager,
    /// Safe-Rust OS runtime handles (child processes, FD streams, TCP/UDP sockets).
    pub(crate) os_state: Rc<RefCell<OsRuntimeState>>,
    /// Cached class IDs for `SB-EXT`, `SB-POSIX`, `SB-BSD-SOCKETS`, `SB-SYS:FD-STREAM`, `SB-GRAY`.
    pub(crate) os_ids: OsCompatIds,
    /// Thread synchronization registry shared across parent and spawned worker VMs.
    pub(crate) sync_registry: Arc<OsSyncRegistry>,
    /// Shared mutable captured lexical cell mapping: local `lexical_cells` idx -> shared registry cell id.
    pub(crate) shared_lexical_cells: HashMap<u32, u64>,
    /// Shared mutable Tier-0 lexical cell mapping: `Rc::as_ptr` -> `(Rc, shared registry cell id)`.
    pub(crate) shared_env_cells: HashMap<usize, (Rc<RefCell<Value>>, u64)>,
    /// Last synced value per shared cell id (local fast equality skip + portable equality check).
    pub(crate) last_synced_cells: HashMap<u64, (Value, PortableValue)>,
    /// Last synced value per special global symbol (dirty-only push).
    pub(crate) last_synced_globals: HashMap<SymbolId, (Value, PortableValue)>,
    /// Last observed `OsSyncRegistry::shared_globals_epoch`.
    pub(crate) seen_globals_epoch: u64,
    /// Last observed `OsSyncRegistry::shared_cells_epoch`.
    pub(crate) seen_cells_epoch: u64,
    /// Cached serialized `RUCLCORE` image keyed by `(core_image_fingerprint, core_epoch, bytes)`.
    pub(crate) cached_core_image: Option<CachedCoreImage>,
    /// Statistical/call profiler state for `SB-SPROF` (`DEBUG_FLAG_PROFILE`).
    pub(crate) profiler: Rc<RefCell<ProfilerState>>,
    /// `SB-ALIEN` & `CFFI` struct/enum/type descriptors.
    pub(crate) ffi_meta: FfiRegistry,
}

impl Default for Vm {
    fn default() -> Self {
        Self::new()
    }
}

impl Vm {
    pub fn new() -> Self {
        Self::new_with_registry(Arc::new(OsSyncRegistry::default()))
    }

    pub(crate) fn new_with_registry(sync_registry: Arc<OsSyncRegistry>) -> Self {
        let mut vm = Self {
            heap: Heap::new(),
            closures: Vec::new(),
            bytecode_chunks: Vec::new(),
            builtins: Vec::new(),
            classes: Vec::new(),
            class_by_name: HashMap::new(),
            class_id_by_object: HashMap::new(),
            generics: Vec::new(),
            accessor_slots: HashMap::new(),
            deftypes: HashMap::new(),
            setf_functions: HashMap::new(),
            setf_expanders: HashMap::new(),
            compiler_macros: HashMap::new(),
            declared_ftypes: HashMap::new(),
            inline_hints: HashMap::new(),
            inline_source_closures: HashMap::new(),
            global_optimize: OptimizePolicy::default(),
            explain_opt: false,
            last_opt_notes: Vec::new(),
            fn_opt_notes: HashMap::new(),
            docstrings: HashMap::new(),
            package_class_id: rucl_core::ClassId(0),
            pathname_cid: rucl_core::ClassId(0),
            logical_pathname_cid: rucl_core::ClassId(0),
            logical_hosts: HashMap::from([
                ("CLTEST".to_string(), Vec::new()),
                ("CLTESTROOT".to_string(), Vec::new()),
            ]),
            builtin_macro_stub: Value::NIL,
            package_values: Vec::new(),
            star_package_sym: None,
            next_method_stack: Vec::new(),
            reader_macros: HashMap::new(),
            dispatch_reader_macros: HashMap::new(),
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
            restart_stack: Vec::new(),
            pending_restart_assoc: None,
            handler_stack: Vec::new(),
            next_restart_id: 1,
            eval_depth: 0,
            restart_class_id: rucl_core::ClassId(0),
            asdf_systems: HashMap::new(),
            asdf_loaded: std::collections::HashSet::new(),
            asdf_loading: std::collections::HashSet::new(),
            asdf_current_dir: None,
            asdf_central_registry_sym: None,
            asdf_fasl_cache_dir: std::env::var_os("RUCL_FASL_CACHE").map(std::path::PathBuf::from),
            compile_warnings: Vec::new(),
            compilation_unit_depth: 0,
            deferred_undef_syms: Vec::new(),
            base_pkg_count: 0,
            base_sym_count: 0,
            base_bc_count: 0,
            base_closure_count: 0,
            base_class_count: 0,
            base_generic_count: 0,
            base_generic_method_counts: Vec::new(),
            base_deftype_syms: std::collections::HashSet::new(),
            native_ffi: Rc::new(RefCell::new(rucl_jit::ffi::NativeFfiState::new())),
            fuel_remaining: None,
            stdout_capture: String::new(),
            snapshots: HashMap::new(),
            start_instant: std::time::Instant::now(),
            evaluator_mode_sym: None,
            kw_auto: Value::NIL,
            kw_interpret: Value::NIL,
            kw_compile: Value::NIL,
            kw_allow_other_keys: Value::NIL,
            accelerated_pkgs: Vec::new(),
            native_closures: Vec::new(),
            jit_native_closures: Vec::new(),
            cached_anon_thread_name: None,
            cached_thread_tag: None,
            bc_stack_pool: Vec::new(),
            jit_entries: Vec::new(),
            jit_arities: Vec::new(),
            jit_closure_bcs: Vec::new(),
            jit_closure_upval_meta: Vec::new(),
            jit_closure_upval_data: Vec::new(),
            lexical_cells: Vec::new(),
            env_cell_bridges: HashMap::new(),
            rc_to_cell_id: HashMap::new(),
            jit_dyn_saves: Vec::new(),
            jit_last_signal: None,
            jit_mv_stash: Vec::new(),
            jit_mv_pair_stash: Value::NIL,
            jit_vec_descs: Vec::new(),
            jit_vec_fps: Vec::new(),
            jit_inst_descs: Vec::new(),
            jit_ht_descs: Vec::new(),
            global_symbol_macros: HashMap::new(),
            maphash_scratch: Vec::new(),
            struct_accessors: HashMap::new(),
            struct_predicates: HashMap::new(),
            active_catch_tags: Vec::new(),
            active_go_tags: Vec::new(),
            string_stream_modes: HashMap::new(),
            file_streams: HashMap::new(),
            file_stream_elem_types: HashMap::new(),
            file_stream_dirty: std::collections::HashSet::new(),
            file_stream_pathnames: HashMap::new(),
            closed_streams: std::collections::HashSet::new(),
            changed_instance_classes: HashMap::new(),
            source_table: SourceTable::default(),
            xref: XrefIndex::default(),
            weak_pointer_cid: rucl_core::ClassId(0),
            finalizers: Vec::new(),
            gc_builtin_idx: u32::MAX,
            active_bc_stacks: Vec::new(),
            tier0_root_cells: Vec::new(),
            tier0_root_vals: Vec::new(),
            in_jit_depth: 0,
            next_major_gc_threshold: 65_536,
            debug_flags: 0,
            debugger_frontend: None,
            debug_level: 0,
            next_debug_frame_id: 1,
            live_frames: Vec::new(),
            debug_bc_stacks: Vec::new(),
            active_handler_case_types: Vec::new(),
            debug_unwinding: false,
            traced_functions: HashMap::new(),
            trace_history: Vec::new(),
            trace_depth: 0,
            next_trace_id: 1,
            step_state: StepState::default(),
            breakpoints: Vec::new(),
            next_breakpoint_id: 1,
            stickers: Vec::new(),
            next_sticker_id: 1,
            presentations: Vec::new(),
            sb_debug_cond_sym: None,
            timeline_state: TimelineManager::default(),
            os_state: Rc::new(RefCell::new(OsRuntimeState::default())),
            os_ids: OsCompatIds::default(),
            sync_registry,
            shared_lexical_cells: HashMap::new(),
            shared_env_cells: HashMap::new(),
            last_synced_cells: HashMap::new(),
            last_synced_globals: HashMap::new(),
            seen_globals_epoch: 0,
            seen_cells_epoch: 0,
            cached_core_image: None,
            profiler: Rc::new(RefCell::new(ProfilerState::default())),
            ffi_meta: FfiRegistry::default(),
        };
        vm.heap.symbols.current_pkg = vm.heap.symbols.cl_pkg;
        vm.kw_allow_other_keys = vm.heap.symbols.intern(":ALLOW-OTHER-KEYS");
        vm.register_builtin_classes();
        vm.register_core_primitives();
        vm.load_bootstrap_stdlib();
        vm.register_all_978_ansi_symbols();
        vm.register_asdf_and_uiop();
        vm.init_package_var();
        vm.prune_cl_exports();
        vm.heap.symbols.current_pkg = vm.heap.symbols.cl_user_pkg;
        vm.base_pkg_count = vm.heap.symbols.packages_slice().len();
        vm.base_sym_count = vm.heap.symbols.symbol_count();
        vm.base_bc_count = vm.bytecode_chunks.len();
        vm.base_closure_count = vm.closures.len();
        vm.base_class_count = vm.classes.len();
        vm.base_generic_count = vm.generics.len();
        vm.base_generic_method_counts = vm.generics.iter().map(|g| g.methods.len()).collect();
        vm.base_deftype_syms = vm.deftypes.keys().copied().collect();
        vm
    }

    /// Boot a fresh VM and load a saved `RUCLCORE` image from disk.
    pub fn load_core_file(path: &std::path::Path) -> Result<(Self, Option<Value>), ControlSignal> {
        let mut vm = Self::new();
        let bytes = std::fs::read(path).map_err(|e| {
            let pv = vm.heap.alloc_str(&path.display().to_string());
            vm.make_error("FILE-ERROR", &e.to_string(), pv)
        })?;
        let toplevel = crate::fasl::load_core_bytes(&mut vm, &bytes)?;
        Ok((vm, toplevel))
    }

    pub(crate) fn alloc_closure_from_parts(
        &mut self,
        name: Option<SymbolId>,
        params: LambdaList,
        body: Vec<Value>,
    ) -> Value {
        let idx = self.closures.len() as u32;
        self.closures.push(Closure {
            name,
            params: Rc::new(params),
            body: Rc::new(body),
            env: LexicalEnv::new(),
            docstring: None,
            call_count: 0,
            compiled_bc: None,
            upval_cells: Vec::new(),
        });
        Value::from_function(0, idx)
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

    /// Eagerly compile an eligible closure when `SB-EXT:*EVALUATOR-MODE*` is `:COMPILE`,
    /// `(optimize (speed 3))` is active, `FTYPE` is declared, or `--explain-opt` is enabled.
    #[inline]
    fn maybe_compile_closure_eager(&mut self, fn_val: Value) {
        let Some((0, c_idx)) = fn_val.as_function() else {
            return;
        };
        let should_compile = self.evaluator_mode() == EvaluatorMode::Compile
            || self.global_optimize.speed >= 3
            || self.explain_opt
            || self.closures.get(c_idx as usize).is_some_and(|cl| {
                cl.name.is_some_and(|s| self.declared_ftypes.contains_key(&s))
                    || Self::body_has_speed_or_type(&self.heap, &cl.body)
            });
        if should_compile {
            let _ = self.compile_closure_idx(c_idx as usize);
        }
    }

    fn body_has_speed_or_type(heap: &Heap, body: &[Value]) -> bool {
        for &form in body {
            let Some(cid) = form.as_cons() else {
                break;
            };
            let Some(hr) = heap.conses.car(cid).as_symbol_raw() else {
                break;
            };
            if heap.symbols.name(SymbolId(hr)) != "DECLARE" {
                break;
            }
            if let Ok(items) = heap.list_to_vec(form) {
                for &clause in &items[1..] {
                    if let Ok(parts) = heap.list_to_vec(clause)
                        && let Some(cs) = parts.first().and_then(|v| v.as_symbol_raw())
                    {
                        let cname = heap.symbols.name(SymbolId(cs));
                        if cname == "OPTIMIZE" || cname == "TYPE" {
                            return true;
                        }
                    }
                }
            }
        }
        false
    }

    pub(crate) fn process_declaration_clause(&mut self, clause: Value) {
        let Ok(parts) = self.heap.list_to_vec(clause) else {
            return;
        };
        let Some(sr) = parts.first().and_then(|v| v.as_symbol_raw()) else {
            return;
        };
        match self.heap.symbols.name(SymbolId(sr)) {
            "SPECIAL" => {
                for &sym_val in &parts[1..] {
                    if let Some(s) = sym_val.as_symbol_raw() {
                        self.heap.symbols.get_mut(SymbolId(s)).is_special = true;
                    }
                }
            }
            "FTYPE" => {
                if let Some((syms, ftype)) = compiler_opt::parse_ftype_clause(self, &parts) {
                    for sym in syms {
                        self.declared_ftypes.insert(sym, ftype.clone());
                    }
                }
            }
            "INLINE" => {
                for &sym_val in &parts[1..] {
                    if let Some(s) = sym_val.as_symbol_raw() {
                        self.inline_hints.insert(SymbolId(s), true);
                    }
                }
            }
            "NOTINLINE" => {
                for &sym_val in &parts[1..] {
                    if let Some(s) = sym_val.as_symbol_raw() {
                        self.inline_hints.insert(SymbolId(s), false);
                    }
                }
            }
            "OPTIMIZE" => {
                for &spec in &parts[1..] {
                    let (qname, qval) = if let Some(qs) = spec.as_symbol_raw() {
                        (self.heap.symbols.name(SymbolId(qs)).to_string(), 3_u8)
                    } else if let Ok(pair) = self.heap.list_to_vec(spec)
                        && pair.len() >= 2
                        && let Some(qs) = pair[0].as_symbol_raw()
                        && let Some(n) = pair[1].as_fixnum()
                    {
                        (
                            self.heap.symbols.name(SymbolId(qs)).to_string(),
                            n.clamp(0, 3) as u8,
                        )
                    } else {
                        continue;
                    };
                    match qname.as_str() {
                        "SPEED" => self.global_optimize.speed = qval,
                        "SAFETY" => self.global_optimize.safety = qval,
                        "DEBUG" => self.global_optimize.debug = qval,
                        "SPACE" => self.global_optimize.space = qval,
                        "COMPILATION-SPEED" => self.global_optimize.compilation_speed = qval,
                        _ => {}
                    }
                }
            }
            _ => {}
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

    fn format_reader_expansion(&self, val: Value) -> String {
        match val.tag() {
            Tag::Symbol => {
                let sym = SymbolId(val.as_symbol_raw().unwrap());
                let entry = self.heap.symbols.get(sym);
                let cur_pkg = self.heap.symbols.current_pkg;
                let is_accessible = entry.package == cur_pkg
                    || entry.package == self.heap.symbols.cl_pkg
                    || entry.package == self.heap.symbols.keyword_pkg;
                if is_accessible {
                    self.heap.prin1(val)
                } else {
                    let pkg_name = self.heap.symbols.package_name(entry.package);
                    format!("{pkg_name}::{}", entry.name)
                }
            }
            Tag::Cons => {
                let mut out = String::from("(");
                let mut cur = val;
                let mut first = true;
                while let Some(cid) = cur.as_cons() {
                    if !first {
                        out.push(' ');
                    }
                    first = false;
                    out.push_str(&self.format_reader_expansion(self.heap.conses.car(cid)));
                    cur = self.heap.conses.cdr(cid);
                }
                if !cur.is_nil() {
                    out.push_str(" . ");
                    out.push_str(&self.format_reader_expansion(cur));
                }
                out.push(')');
                out
            }
            _ => self.heap.prin1(val),
        }
    }

    /// Expand any user-registered `set-macro-character` / `set-dispatch-macro-character` reader macros in `src`.
    pub fn preprocess_reader_macros(&mut self, src: &str) -> Result<String, ControlSignal> {
        if self.reader_macros.is_empty() && self.dispatch_reader_macros.is_empty() {
            return Ok(src.to_string());
        }
        if self.reader_macros.is_empty()
            && self
                .dispatch_reader_macros
                .keys()
                .all(|&(dc, _)| !src.contains(dc))
        {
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
            if self.dispatch_reader_macros.keys().any(|&(dc, _)| dc == c) {
                let mut j = i + 1;
                let mut arg_val: Option<i64> = None;
                while j < chars.len() && chars[j].is_ascii_digit() {
                    let d = i64::from(chars[j] as u8 - b'0');
                    arg_val = Some(arg_val.unwrap_or(0).saturating_mul(10).saturating_add(d));
                    j += 1;
                }
                if j < chars.len()
                    && let Some(&macro_fn) = self
                        .dispatch_reader_macros
                        .get(&(c, chars[j].to_ascii_uppercase()))
                {
                    let sub_ch = chars[j];
                    i = j + 1;
                    let start = i;
                    while i < chars.len()
                        && !chars[i].is_whitespace()
                        && chars[i] != ')'
                        && chars[i] != '('
                    {
                        i += 1;
                    }
                    let token_str: String = chars[start..i].iter().collect();
                    let s_idx = self.heap.vectors.len() as u32;
                    self.heap.vectors.push(SpecializedVector::String(token_str));
                    let stream_val = Value::from_vector(1, s_idx);
                    let sub_val = Value::from_char(sub_ch);
                    let arg_v = arg_val.map_or(Value::NIL, Value::from_fixnum);
                    let mut env = LexicalEnv::new();
                    let expanded =
                        self.apply_function(macro_fn, &[stream_val, sub_val, arg_v], &mut env)?;
                    out.push_str(&self.format_reader_expansion(expanded));
                    continue;
                }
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
                out.push_str(&self.format_reader_expansion(expanded));
                continue;
            }
            out.push(c);
            i += 1;
        }
        Ok(out)
    }

    /// Evaluate a single top-level form under the active `SB-EXT:*EVALUATOR-MODE*`.
    pub fn eval_toplevel(&mut self, mut raw_form: Value) -> Result<Value, ControlSignal> {
        let is_top = self.eval_depth == 0;
        if is_top {
            self.debug_unwinding = false;
            if self.heap.conses.nursery_is_full() {
                self.collect_minor_gc_with_extra(&mut [&mut raw_form]);
            }
            if self.heap.conses.old_len() >= self.next_major_gc_threshold {
                let _ = self.collect_major_gc_with_extra(&mut [&mut raw_form]);
            }
        }
        let cons_spans = &mut self.source_table.cons_spans;
        raw_form = self
            .heap
            .conses
            .promote_subtree_to_old_with(raw_form, &mut |n_idx, old_idx| {
                let n_cid = rucl_core::ConsId {
                    index: n_idx,
                    is_nursery: true,
                };
                if let Some(sp) = cons_spans.remove(&n_cid) {
                    cons_spans.insert(
                        rucl_core::ConsId {
                            index: old_idx,
                            is_nursery: false,
                        },
                        sp,
                    );
                }
            });
        let saved_root_vals = self.tier0_root_vals.len();
        self.tier0_root_vals.push(raw_form);
        let res = match self.eval_toplevel_inner(raw_form) {
            Ok(v) => Ok(v),
            Err(ControlSignal::Condition(rep)) if self.debug_flags != 0 && !self.debug_unwinding => {
                self.maybe_debug_condition(rep)
            }
            Err(other) => Err(other),
        };
        self.tier0_root_vals.truncate(saved_root_vals);
        if is_top {
            self.debug_unwinding = false;
        }
        res
    }

    fn eval_toplevel_inner(&mut self, raw_form: Value) -> Result<Value, ControlSignal> {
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
                    self.eval_depth += 1;
                    while let Some(sub_cid) = cur.as_cons() {
                        let sub_form = self.heap.conses.car(sub_cid);
                        match self.eval_toplevel(sub_form) {
                            Ok(v) => last = v,
                            Err(e) => {
                                self.eval_depth -= 1;
                                return Err(e);
                            }
                        }
                        cur = self.heap.conses.cdr(sub_cid);
                    }
                    self.eval_depth -= 1;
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
                        | "DEFTYPE"
                        | "DEFINE-COMPILER-MACRO"
                        | "DEFINE-SETF-EXPANDER"
                        | "DEFINE-MODIFY-MACRO"
                        | "DEFINE-CONSTANT"
                        | "DEFSETF"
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

    fn sync_reader_state(&self, reader: &mut Reader<'_>) {
        if let Some(cl_pkg) = self.heap.symbols.find_package("COMMON-LISP")
            && let Some(feat_sym) = self.heap.symbols.find_in(cl_pkg, "*FEATURES*")
        {
            let mut cur = self.heap.symbols.get(feat_sym).value;
            let mut feats = Vec::new();
            while let Some(cid) = cur.as_cons() {
                let item = self.heap.conses.car(cid);
                if let Some(s) = item.as_symbol_raw() {
                    let name = self.heap.symbols.name(SymbolId(s));
                    let clean = name.strip_prefix(':').unwrap_or(name);
                    feats.push(clean.to_string());
                }
                cur = self.heap.conses.cdr(cid);
            }
            if !feats.is_empty() {
                reader.features = feats;
            }
        }
        reader.read_base = self
            .cl_special_value("*READ-BASE*")
            .and_then(Value::as_fixnum)
            .filter(|&b| (2..=36).contains(&b))
            .map_or(10, |b| b as u32);
        reader.read_suppress = self
            .cl_special_value("*READ-SUPPRESS*")
            .is_some_and(|v| !v.is_nil());
        reader.readtable_case = self
            .cl_special_value("*READTABLE*")
            .and_then(Value::as_vector)
            .and_then(|(k, idx)| {
                if k == 0
                    && let Some(SpecializedVector::General(elems)) =
                        self.heap.vectors.get(idx as usize)
                    && let Some(&case_val) = elems.get(1)
                {
                    Some(self.designator_str(case_val))
                } else {
                    None
                }
            })
            .map_or(rucl_reader::ReadtableCase::Upcase, |c| match c.as_str() {
                "DOWNCASE" => rucl_reader::ReadtableCase::Downcase,
                "PRESERVE" => rucl_reader::ReadtableCase::Preserve,
                "INVERT" => rucl_reader::ReadtableCase::Invert,
                _ => rucl_reader::ReadtableCase::Upcase,
            });
    }

    fn eval_struct_literal(&mut self, form: Value) -> Result<Value, ControlSignal> {
        let items = self
            .heap
            .list_to_vec(form)
            .map_err(|m| self.make_error("READER-ERROR", &m, form))?;
        if items.is_empty() || !(items.len() - 1).is_multiple_of(2) {
            return Err(self.make_error(
                "READER-ERROR",
                "Malformed #S(...) structure literal",
                form,
            ));
        }
        let Some(sym_raw) = items[0].as_symbol_raw() else {
            return Err(self.make_error(
                "READER-ERROR",
                "Structure type in #S(...) must be a symbol",
                items[0],
            ));
        };
        let struct_sym = SymbolId(sym_raw);
        let Some(cid) = self.class_by_name.get(&struct_sym).copied() else {
            return Err(self.make_error(
                "READER-ERROR",
                &format!("Unknown structure type in #S: {}", self.heap.symbols.name(struct_sym)),
                items[0],
            ));
        };
        let struct_obj_cid = self
            .heap
            .symbols
            .find_in(self.heap.symbols.cl_pkg, "STRUCTURE-OBJECT")
            .and_then(|s| self.class_by_name.get(&s).copied());
        let meta = self.classes[cid.0 as usize].clone();
        if struct_obj_cid.is_none_or(|scid| cid == scid || !meta.cpl.contains(&scid)) {
            return Err(self.make_error(
                "READER-ERROR",
                &format!("{} is not a DEFSTRUCT type in #S(...)", self.heap.symbols.name(struct_sym)),
                items[0],
            ));
        }

        let key_name = |v: Value| -> Result<String, ControlSignal> {
            if let Some(s) = v.as_symbol_raw() {
                return Ok(self.heap.symbols.name(SymbolId(s)).to_string());
            }
            if let Some(s) = self.heap.get_str(v) {
                return Ok(s);
            }
            if let Some(ch) = v.as_char() {
                return Ok(ch.to_string());
            }
            Err(self.make_error(
                "READER-ERROR",
                "Invalid slot key in #S(...) structure literal",
                v,
            ))
        };

        let mut pairs = Vec::with_capacity((items.len() - 1) / 2);
        for pair in items[1..].as_chunks::<2>().0 {
            pairs.push((key_name(pair[0])?, pair[1]));
        }
        let allow_other = pairs
            .iter()
            .find(|(k, _)| k == "ALLOW-OTHER-KEYS")
            .is_some_and(|(_, v)| !v.is_nil());

        let mut vals = Vec::with_capacity(meta.slots.len());
        let mut env = LexicalEnv::new();
        for (idx, (_, _, default_val)) in meta.slots.iter().enumerate() {
            let initform = meta
                .struct_initforms
                .get(idx)
                .copied()
                .unwrap_or(*default_val);
            let v = if initform.is_nil() {
                Value::NIL
            } else {
                self.eval(initform, &mut env)?
            };
            vals.push(v);
        }
        let mut seen = vec![false; meta.slots.len()];
        for (k, v) in pairs {
            if let Some(idx) = meta
                .slots
                .iter()
                .position(|&(slot_sym, _, _)| self.heap.symbols.name(slot_sym) == k)
            {
                if !seen[idx] {
                    seen[idx] = true;
                    vals[idx] = v;
                }
            } else if k != "ALLOW-OTHER-KEYS" && !allow_other {
                return Err(self.make_error(
                    "ERROR",
                    &format!("Unknown slot {k} for structure #S({})", self.heap.symbols.name(struct_sym)),
                    form,
                ));
            }
        }
        Ok(self.heap.alloc_instance(cid, vals))
    }

    /// Construct a `Reader` synchronized with `*FEATURES*`, `*READ-BASE*`, `*READ-SUPPRESS*`, and `*READTABLE*`.
    pub fn make_reader<'a>(&self, src: &'a str) -> Reader<'a> {
        let mut reader = Reader::new(src);
        self.sync_reader_state(&mut reader);
        reader
    }

    /// Read the next top-level form using this VM for `#.`, `#P`, and `#S`.
    pub fn read_next_with_vm(
        &mut self,
        reader: &mut Reader<'_>,
    ) -> Result<Option<Value>, ControlSignal> {
        let cur_pkg = self.current_package_id();
        self.heap.symbols.current_pkg = cur_pkg;
        self.sync_reader_state(reader);
        struct VmReadCtx<'a> {
            vm: &'a mut Vm,
            signal: Option<ControlSignal>,
        }
        impl ReadEvalContext for VmReadCtx<'_> {
            fn heap(&self) -> &Heap {
                &self.vm.heap
            }
            fn heap_mut(&mut self) -> &mut Heap {
                &mut self.vm.heap
            }
            fn eval_read_time(&mut self, form: Value) -> Result<Value, String> {
                if let Some(cl_pkg) = self.vm.heap.symbols.find_package("COMMON-LISP")
                    && let Some(re_sym) = self.vm.heap.symbols.find_in(cl_pkg, "*READ-EVAL*")
                    && self.vm.heap.symbols.get(re_sym).value.is_nil()
                {
                    return Err(
                        "Read-time evaluation (#.) is disabled because *READ-EVAL* is NIL"
                            .to_string(),
                    );
                }
                let mut env = LexicalEnv::new();
                match self.vm.eval(form, &mut env) {
                    Ok(v) => Ok(v),
                    Err(sig) => {
                        let msg = format!("{sig:?}");
                        self.signal = Some(sig);
                        Err(msg)
                    }
                }
            }
            fn make_pathname_from_str(&mut self, s: &str) -> Option<Value> {
                Some(self.vm.parse_pathname_str(s))
            }
            fn make_struct_from_form(&mut self, form: Value) -> Result<Option<Value>, String> {
                match self.vm.eval_struct_literal(form) {
                    Ok(v) => Ok(Some(v)),
                    Err(sig) => {
                        let msg = format!("{sig:?}");
                        self.signal = Some(sig);
                        Err(msg)
                    }
                }
            }
            fn record_form_span(&mut self, form: Value, span: rucl_reader::Span) {
                self.vm.source_table.record_read_span(form, span);
            }
        }
        let mut ctx = VmReadCtx {
            vm: self,
            signal: None,
        };
        match reader.read_next_with_eval(&mut ctx) {
            Ok(opt) => Ok(opt),
            Err(e) => {
                if let Some(sig) = ctx.signal {
                    Err(sig)
                } else {
                    Err(self.make_error("READER-ERROR", &e.to_string(), Value::NIL))
                }
            }
        }
    }

    pub(crate) fn stream_compound_kind(&self, v: Value) -> Option<&'static str> {
        let (0, v_idx) = v.as_vector()? else {
            return None;
        };
        let SpecializedVector::General(items) = self.heap.vectors.get(v_idx as usize)? else {
            return None;
        };
        if items.len() < 2 {
            return None;
        }
        let tag_sym = items[0].as_symbol_raw()?;
        if !self.heap.symbols.is_keyword(SymbolId(tag_sym))
            || self.heap.symbols.name(SymbolId(tag_sym)) != "RUCL-STREAM"
        {
            return None;
        }
        let kind_sym = items[1].as_symbol_raw()?;
        match self.heap.symbols.name(SymbolId(kind_sym)) {
            "BROADCAST" => Some("BROADCAST"),
            "CONCATENATED" => Some("CONCATENATED"),
            "TWO-WAY" => Some("TWO-WAY"),
            "ECHO" => Some("ECHO"),
            "SYNONYM" => Some("SYNONYM"),
            _ => None,
        }
    }

    #[inline]
    pub(crate) fn instance_class_and_idx(&self, val: Value) -> Option<(rucl_core::ClassId, u32)> {
        let (cid, idx) = val.as_instance()?;
        let eff = self
            .changed_instance_classes
            .get(&idx)
            .copied()
            .unwrap_or(cid);
        Some((eff, idx))
    }

    pub(crate) fn is_stream_value(&self, v: Value) -> bool {
        if self.stream_compound_kind(v).is_some() {
            return true;
        }
        if let Some((1, idx)) = v.as_vector()
            && self.string_stream_modes.contains_key(&idx)
        {
            return true;
        }
        if let Some((cid, _)) = self.instance_class_and_idx(v) {
            return self
                .heap
                .symbols
                .find_package("COMMON-LISP")
                .and_then(|pkg| self.heap.symbols.find_in(pkg, "STREAM"))
                .and_then(|sym| self.class_by_name.get(&sym).copied())
                .is_some_and(|stream_cid| {
                    cid == stream_cid || self.classes[cid.0 as usize].cpl.contains(&stream_cid)
                });
        }
        false
    }

    pub(crate) fn resolve_stream_target(&self, stream_arg: Value, output: bool) -> Value {
        let mut target = if stream_arg.is_nil() {
            let var = if output {
                "*STANDARD-OUTPUT*"
            } else {
                "*STANDARD-INPUT*"
            };
            self.heap
                .symbols
                .find_in(self.heap.symbols.cl_pkg, var)
                .map_or(Value::T, |sym| self.heap.symbols.get(sym).value)
        } else if stream_arg == Value::T {
            self.heap
                .symbols
                .find_in(self.heap.symbols.cl_pkg, "*TERMINAL-IO*")
                .map_or(Value::T, |sym| self.heap.symbols.get(sym).value)
        } else {
            stream_arg
        };
        for _ in 0..8 {
            if let Some(kind) = self.stream_compound_kind(target)
                && let Some((_, v_idx)) = target.as_vector()
                && let SpecializedVector::General(items) = &self.heap.vectors[v_idx as usize]
            {
                match kind {
                    "SYNONYM" => {
                        if let Some(sr) = items.get(2).and_then(|x| x.as_symbol_raw()) {
                            target = self.heap.symbols.get(SymbolId(sr)).value;
                            continue;
                        }
                    }
                    "TWO-WAY" | "ECHO" => {
                        let slot = if output { 3 } else { 2 };
                        if let Some(&sub) = items.get(slot) {
                            target = sub;
                            continue;
                        }
                    }
                    _ => {}
                }
            }
            break;
        }
        target
    }

    pub(crate) fn is_input_stream(&self, v: Value) -> bool {
        if let Some((1, idx)) = v.as_vector()
            && let Some(&mode) = self.string_stream_modes.get(&idx)
        {
            return matches!(mode, 1 | 4);
        }
        if v.as_instance().is_some() {
            if self.is_fd_stream(v) {
                return self.is_fd_input_stream(v);
            }
            if self.is_gray_stream(v) {
                return self.is_gray_input_stream(v);
            }
        }
        if let Some(kind) = self.stream_compound_kind(v) {
            return match kind {
                "CONCATENATED" | "TWO-WAY" | "ECHO" => true,
                "SYNONYM" => {
                    if let Some((_, v_idx)) = v.as_vector()
                        && let SpecializedVector::General(items) = &self.heap.vectors[v_idx as usize]
                        && let Some(sr) = items.get(2).and_then(|s| s.as_symbol_raw())
                    {
                        let target = self.heap.symbols.get(SymbolId(sr)).value;
                        return self.is_input_stream(target);
                    }
                    false
                }
                _ => false,
            };
        }
        self.is_stream_value(v)
    }

    pub(crate) fn is_output_stream(&self, v: Value) -> bool {
        if let Some((1, idx)) = v.as_vector()
            && let Some(&mode) = self.string_stream_modes.get(&idx)
        {
            return matches!(mode, 2 | 4);
        }
        if v.as_instance().is_some() {
            if self.is_fd_stream(v) {
                return self.is_fd_output_stream(v);
            }
            if self.is_gray_stream(v) {
                return self.is_gray_output_stream(v);
            }
        }
        if let Some(kind) = self.stream_compound_kind(v) {
            return match kind {
                "BROADCAST" | "TWO-WAY" | "ECHO" => true,
                "SYNONYM" => {
                    if let Some((_, v_idx)) = v.as_vector()
                        && let SpecializedVector::General(items) = &self.heap.vectors[v_idx as usize]
                        && let Some(sr) = items.get(2).and_then(|s| s.as_symbol_raw())
                    {
                        let target = self.heap.symbols.get(SymbolId(sr)).value;
                        return self.is_output_stream(target);
                    }
                    false
                }
                _ => false,
            };
        }
        self.is_stream_value(v)
    }

    pub(crate) fn write_str_to_stream(&mut self, stream_opt: Option<Value>, s: &str) {
        let mut target = match stream_opt {
            None | Some(Value::NIL) => self
                .heap
                .symbols
                .find_in(self.heap.symbols.cl_pkg, "*STANDARD-OUTPUT*")
                .map_or(Value::T, |sym| self.heap.symbols.get(sym).value),
            Some(Value::T) => self
                .heap
                .symbols
                .find_in(self.heap.symbols.cl_pkg, "*TERMINAL-IO*")
                .map_or(Value::T, |sym| self.heap.symbols.get(sym).value),
            Some(v) => v,
        };
        for _ in 0..8 {
            if let Some(kind) = self.stream_compound_kind(target) {
                if let Some((_, v_idx)) = target.as_vector()
                    && let SpecializedVector::General(items) =
                        self.heap.vectors[v_idx as usize].clone()
                {
                    match kind {
                        "SYNONYM" => {
                            if let Some(sr) = items.get(2).and_then(|x| x.as_symbol_raw()) {
                                target = self.heap.symbols.get(SymbolId(sr)).value;
                                continue;
                            }
                            return;
                        }
                        "TWO-WAY" | "ECHO" => {
                            if let Some(&out_s) = items.get(3) {
                                target = out_s;
                                continue;
                            }
                            return;
                        }
                        "BROADCAST" => {
                            if let Some(&list_v) = items.get(2)
                                && let Ok(subs) = self.heap.list_to_vec(list_v)
                            {
                                for sub in subs {
                                    self.write_str_to_stream(Some(sub), s);
                                }
                            }
                            return;
                        }
                        _ => return,
                    }
                }
            }
            break;
        }
        if target.as_instance().is_some() {
            if self.is_fd_stream(target) {
                let _ = self.fd_stream_write_str(target, s);
                return;
            }
            if self.is_gray_stream(target) {
                let _ = self.gray_write_string(target, s);
                return;
            }
        }
        if let Some((1, s_idx)) = target.as_vector()
            && let Some(SpecializedVector::String(buf)) = self.heap.vectors.get_mut(s_idx as usize)
        {
            buf.push_str(s);
            if self.file_streams.contains_key(&s_idx) {
                self.file_stream_dirty.insert(s_idx);
            }
            return;
        }
        self.stdout_capture.push_str(s);
        if (self.debug_flags & DEBUG_FLAG_RECORD) != 0 {
            self.record_stdout_chunk(s);
        }
    }

    pub(crate) fn output_stream_at_line_start(&self, stream_opt: Option<Value>) -> bool {
        let mut target = match stream_opt {
            None | Some(Value::NIL) => self
                .heap
                .symbols
                .find_in(self.heap.symbols.cl_pkg, "*STANDARD-OUTPUT*")
                .map_or(Value::T, |sym| self.heap.symbols.get(sym).value),
            Some(Value::T) => self
                .heap
                .symbols
                .find_in(self.heap.symbols.cl_pkg, "*TERMINAL-IO*")
                .map_or(Value::T, |sym| self.heap.symbols.get(sym).value),
            Some(v) => v,
        };
        for _ in 0..8 {
            if let Some(kind) = self.stream_compound_kind(target)
                && let Some((_, v_idx)) = target.as_vector()
                && let SpecializedVector::General(items) = &self.heap.vectors[v_idx as usize]
            {
                match kind {
                    "SYNONYM" => {
                        if let Some(sr) = items.get(2).and_then(|x| x.as_symbol_raw()) {
                            target = self.heap.symbols.get(SymbolId(sr)).value;
                            continue;
                        }
                        return true;
                    }
                    "TWO-WAY" | "ECHO" => {
                        if let Some(&out_s) = items.get(3) {
                            target = out_s;
                            continue;
                        }
                        return true;
                    }
                    _ => break,
                }
            }
            break;
        }
        if let Some((1, s_idx)) = target.as_vector()
            && let Some(SpecializedVector::String(buf)) = self.heap.vectors.get(s_idx as usize)
        {
            return buf.is_empty() || buf.ends_with('\n');
        }
        if target.as_instance().is_some() && self.is_fd_stream(target) {
            return self.is_fd_stream_at_line_start(target);
        }
        self.stdout_capture.is_empty() || self.stdout_capture.ends_with('\n')
    }

    fn cl_special_value(&self, name: &str) -> Option<Value> {
        self.heap
            .symbols
            .find_in(self.heap.symbols.cl_pkg, name)
            .map(|sym| self.heap.symbols.get(sym).value)
            .filter(|&v| v != Value::UNBOUND)
    }

    pub(crate) fn parse_write_kwargs(&self, args: &[Value]) -> WriteKwargs {
        let mut kw = WriteKwargs::default();
        for pair in args.as_chunks::<2>().0 {
            match self.designator_str(pair[0]).as_str() {
                "STREAM" => kw.stream = Some(pair[1]),
                "ESCAPE" => kw.escape = Some(!pair[1].is_nil()),
                "READABLY" => kw.readably = Some(!pair[1].is_nil()),
                "BASE" => {
                    if let Some(b) = pair[1].as_fixnum()
                        && (2..=36).contains(&b)
                    {
                        kw.base = Some(b as u32);
                    }
                }
                "RADIX" => kw.radix = Some(!pair[1].is_nil()),
                "CASE" => kw.case = Some(self.designator_str(pair[1])),
                "GENSYM" => kw.gensym = Some(!pair[1].is_nil()),
                "LEVEL" => {
                    if pair[1].is_nil() {
                        kw.level = PrintLimitOverride::Unlimited;
                    } else if let Some(n) = self.heap.get_int(pair[1]) {
                        let clamped = usize::try_from(n.max(0)).unwrap_or(usize::MAX);
                        kw.level = PrintLimitOverride::Bounded(clamped);
                    }
                }
                "LENGTH" => {
                    if pair[1].is_nil() {
                        kw.length = PrintLimitOverride::Unlimited;
                    } else if let Some(n) = self.heap.get_int(pair[1]) {
                        let clamped = usize::try_from(n.max(0)).unwrap_or(usize::MAX);
                        kw.length = PrintLimitOverride::Bounded(clamped);
                    }
                }
                "CIRCLE" => kw.circle = Some(!pair[1].is_nil()),
                "ARRAY" => kw.array = Some(!pair[1].is_nil()),
                _ => {}
            }
        }
        kw
    }

    pub(crate) fn format_condition_str(&self, val: Value) -> Option<String> {
        let (cid, inst_idx) = self.instance_class_and_idx(val)?;
        let cond_sym = self
            .heap
            .symbols
            .find_in(self.heap.symbols.cl_pkg, "CONDITION")?;
        let &cond_cid = self.class_by_name.get(&cond_sym)?;
        if cid != cond_cid && !self.classes[cid.0 as usize].cpl.contains(&cond_cid) {
            return None;
        }
        if let Some(fc_sym) = self
            .heap
            .symbols
            .find_in(self.heap.symbols.cl_pkg, "FORMAT-CONTROL")
            && let Some(slot_idx) = self.classes[cid.0 as usize]
                .slots
                .iter()
                .position(|s| s.0 == fc_sym)
            && let Some(msg) = self.heap.get_str(self.heap.instances[inst_idx as usize][slot_idx])
            && !msg.is_empty()
        {
            return Some(msg);
        }
        Some(self.heap.symbols.name(self.classes[cid.0 as usize].name).to_string())
    }

    fn check_readable_value(
        &self,
        val: Value,
        visited: &mut std::collections::HashSet<u64>,
        depth: usize,
    ) -> Result<(), ControlSignal> {
        if depth > 256 {
            return Ok(());
        }
        if self.is_pathname_val(val) {
            if !self.pathname_is_printable_readably(val) {
                return Err(self.make_error(
                    "PRINT-NOT-READABLE",
                    "Pathname cannot be printed readably",
                    val,
                ));
            }
            return Ok(());
        }
        if val.is_cons() {
            if !visited.insert(val.0) {
                return Ok(());
            }
            let mut cur = val;
            let mut steps = 0usize;
            while let Some(cid) = cur.as_cons() {
                self.check_readable_value(self.heap.conses.car(cid), visited, depth + 1)?;
                cur = self.heap.conses.cdr(cid);
                if cur.is_cons() && !visited.insert(cur.0) {
                    return Ok(());
                }
                steps += 1;
                if steps > 4096 {
                    return Ok(());
                }
            }
            return self.check_readable_value(cur, visited, depth + 1);
        }
        if let Some((0, v_idx)) = val.as_vector()
            && self.heap.hash_table_id(val).is_none()
            && !self.is_readtable_val(val)
            && self.stream_compound_kind(val).is_none()
        {
            if !visited.insert(val.0) {
                return Ok(());
            }
            if let SpecializedVector::General(elems) = &self.heap.vectors[v_idx as usize] {
                let limit = if self.heap.vector_dimensions(val).is_some() {
                    elems.len()
                } else {
                    self.heap.vector_active_len(val).unwrap_or(elems.len())
                };
                for &e in &elems[..limit.min(elems.len())] {
                    self.check_readable_value(e, visited, depth + 1)?;
                }
            }
            return Ok(());
        }
        if let Some(struct_cid) = self
            .heap
            .symbols
            .find_in(self.heap.symbols.cl_pkg, "STRUCTURE-OBJECT")
            .and_then(|s| self.class_by_name.get(&s).copied())
            && let Some((cid, inst_idx)) = self.instance_class_and_idx(val)
            && cid != struct_cid
            && self.classes[cid.0 as usize].cpl.contains(&struct_cid)
        {
            if !visited.insert(val.0) {
                return Ok(());
            }
            if let Some(slot_vals) = self.heap.instances.get(inst_idx as usize) {
                for &sv in slot_vals {
                    self.check_readable_value(sv, visited, depth + 1)?;
                }
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn format_with_print_vars_checked(
        &self,
        val: Value,
        escape_override: Option<bool>,
        readably_override: Option<bool>,
        base_override: Option<u32>,
        radix_override: Option<bool>,
        case_override: Option<&str>,
        gensym_override: Option<bool>,
        level_override: PrintLimitOverride,
        length_override: PrintLimitOverride,
        circle_override: Option<bool>,
        array_override: Option<bool>,
    ) -> Result<String, ControlSignal> {
        let readably = readably_override.unwrap_or_else(|| {
            self.cl_special_value("*PRINT-READABLY*")
                .is_some_and(|v| !v.is_nil())
        });
        if readably {
            let mut visited = std::collections::HashSet::new();
            self.check_readable_value(val, &mut visited, 0)?;
        }
        let mut out = String::new();
        self.format_into_with_print_vars_ext(
            val,
            &mut out,
            escape_override,
            readably_override,
            base_override,
            radix_override,
            case_override,
            gensym_override,
            level_override,
            length_override,
            circle_override,
            array_override,
        );
        Ok(out)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn format_with_print_vars(
        &self,
        val: Value,
        escape_override: Option<bool>,
        readably_override: Option<bool>,
        base_override: Option<u32>,
        radix_override: Option<bool>,
        case_override: Option<&str>,
        gensym_override: Option<bool>,
    ) -> String {
        let mut out = String::new();
        self.format_into_with_print_vars(
            val,
            &mut out,
            escape_override,
            readably_override,
            base_override,
            radix_override,
            case_override,
            gensym_override,
        );
        out
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn format_into_with_print_vars(
        &self,
        val: Value,
        out: &mut String,
        escape_override: Option<bool>,
        readably_override: Option<bool>,
        base_override: Option<u32>,
        radix_override: Option<bool>,
        case_override: Option<&str>,
        gensym_override: Option<bool>,
    ) {
        self.format_into_with_print_vars_ext(
            val,
            out,
            escape_override,
            readably_override,
            base_override,
            radix_override,
            case_override,
            gensym_override,
            PrintLimitOverride::Inherit,
            PrintLimitOverride::Inherit,
            None,
            None,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn format_into_with_print_vars_ext(
        &self,
        val: Value,
        out: &mut String,
        escape_override: Option<bool>,
        readably_override: Option<bool>,
        base_override: Option<u32>,
        radix_override: Option<bool>,
        case_override: Option<&str>,
        gensym_override: Option<bool>,
        level_override: PrintLimitOverride,
        length_override: PrintLimitOverride,
        circle_override: Option<bool>,
        array_override: Option<bool>,
    ) {
        let readably = readably_override.unwrap_or_else(|| {
            self.cl_special_value("*PRINT-READABLY*")
                .is_some_and(|v| !v.is_nil())
        });
        let escape = readably
            || escape_override.unwrap_or_else(|| {
                self.cl_special_value("*PRINT-ESCAPE*")
                    .is_none_or(|v| !v.is_nil())
            });
        let base = base_override
            .or_else(|| {
                self.cl_special_value("*PRINT-BASE*")
                    .and_then(Value::as_fixnum)
                    .filter(|&b| (2..=36).contains(&b))
                    .map(|b| b as u32)
            })
            .unwrap_or(10);
        let radix = radix_override.unwrap_or_else(|| {
            self.cl_special_value("*PRINT-RADIX*")
                .is_some_and(|v| !v.is_nil())
        });
        let dyn_case = case_override.map_or_else(
            || {
                self.cl_special_value("*PRINT-CASE*")
                    .map_or_else(|| "UPCASE".to_string(), |v| self.designator_str(v))
            },
            str::to_string,
        );
        let gensym = gensym_override.unwrap_or_else(|| {
            self.cl_special_value("*PRINT-GENSYM*")
                .is_none_or(|v| !v.is_nil())
        });
        let level = match level_override {
            PrintLimitOverride::Unlimited => None,
            PrintLimitOverride::Bounded(n) => Some(n),
            PrintLimitOverride::Inherit => {
                if readably {
                    None
                } else {
                    self.cl_special_value("*PRINT-LEVEL*")
                        .filter(|v| !v.is_nil())
                        .and_then(|v| self.heap.get_int(v))
                        .map(|n| usize::try_from(n.max(0)).unwrap_or(usize::MAX))
                }
            }
        };
        let length = match length_override {
            PrintLimitOverride::Unlimited => None,
            PrintLimitOverride::Bounded(n) => Some(n),
            PrintLimitOverride::Inherit => {
                if readably {
                    None
                } else {
                    self.cl_special_value("*PRINT-LENGTH*")
                        .filter(|v| !v.is_nil())
                        .and_then(|v| self.heap.get_int(v))
                        .map(|n| usize::try_from(n.max(0)).unwrap_or(usize::MAX))
                }
            }
        };
        let circle = circle_override.unwrap_or_else(|| {
            self.cl_special_value("*PRINT-CIRCLE*")
                .is_some_and(|v| !v.is_nil())
        });
        let array = array_override.unwrap_or_else(|| {
            self.cl_special_value("*PRINT-ARRAY*")
                .is_none_or(|v| !v.is_nil())
        });
        let mut shared_counts = HashMap::new();
        if circle {
            self.collect_circle_counts(val, gensym, &mut shared_counts, 0);
        }
        let mut ctx = PrintContext {
            escape,
            base,
            radix_mode: if radix {
                RadixMode::Show
            } else {
                RadixMode::Omit
            },
            print_case: &dyn_case,
            gensym,
            level,
            length,
            circle_mode: if circle {
                CircleMode::Detect
            } else {
                CircleMode::Off
            },
            array_detail: if readably || array {
                ArrayDetail::Full
            } else {
                ArrayDetail::Summary
            },
            shared_counts,
            assigned_labels: HashMap::new(),
            next_label: 0,
            active: Vec::new(),
        };
        self.fmt_with_print_vars(val, out, &mut ctx, 0);
    }

    fn readtable_case_name(&self) -> String {
        self.cl_special_value("*READTABLE*")
            .and_then(rucl_core::Value::as_vector)
            .and_then(|(k, idx)| {
                if k == 0
                    && let Some(SpecializedVector::General(elems)) =
                        self.heap.vectors.get(idx as usize)
                    && let Some(&case_val) = elems.get(1)
                {
                    Some(self.designator_str(case_val))
                } else {
                    None
                }
            })
            .unwrap_or_else(|| "UPCASE".to_string())
    }

    fn fmt_symbol_token(
        out: &mut String,
        name: &str,
        escape: bool,
        base: u32,
        rt_case: &str,
        print_case: &str,
    ) {
        let has_upper = name.bytes().any(|b| b.is_ascii_uppercase());
        let has_lower = name.bytes().any(|b| b.is_ascii_lowercase());
        let looks_like_number = !name.is_empty()
            && name != "1+"
            && name != "1-"
            && name != "+"
            && name != "-"
            && (name.bytes().all(|b| b == b'.')
                || BigInt::from_str_radix(name, base).is_some()
                || name.strip_suffix('.').is_some_and(|s| {
                    s != "+" && s != "-" && BigInt::from_str_radix(s, 10).is_some()
                })
                || name.split_once('/').is_some_and(|(a, b)| {
                    !a.is_empty()
                        && !b.is_empty()
                        && a != "+"
                        && a != "-"
                        && !b.starts_with(['+', '-'])
                        && BigInt::from_str_radix(a, base).is_some()
                        && BigInt::from_str_radix(b, base).is_some()
                })
                || (name.bytes().any(|b| b.is_ascii_digit())
                    && name
                        .replace(['D', 'd', 'F', 'f', 'S', 's', 'L', 'l'], "e")
                        .parse::<f64>()
                        .is_ok()));
        let needs_esc = escape
            && (name.is_empty()
                || looks_like_number
                || name.starts_with('#')
                || name.chars().any(|c| {
                    c.is_whitespace()
                        || matches!(
                            c,
                            '(' | ')' | '"' | '\'' | '`' | ',' | ';' | ':' | '|' | '\\'
                        )
                })
                || (rt_case == "UPCASE" && has_lower)
                || (rt_case == "DOWNCASE" && has_upper));
        if needs_esc {
            out.push('|');
            for ch in name.chars() {
                if ch == '|' || ch == '\\' {
                    out.push('\\');
                }
                out.push(ch);
            }
            out.push('|');
            return;
        }
        match rt_case {
            "PRESERVE" => out.push_str(name),
            "INVERT" => {
                if has_upper && !has_lower {
                    for ch in name.chars() {
                        out.push(ch.to_ascii_lowercase());
                    }
                } else if has_lower && !has_upper {
                    for ch in name.chars() {
                        out.push(ch.to_ascii_uppercase());
                    }
                } else {
                    out.push_str(name);
                }
            }
            "DOWNCASE" => match print_case {
                "UPCASE" => {
                    for ch in name.chars() {
                        out.push(ch.to_ascii_uppercase());
                    }
                }
                "CAPITALIZE" => {
                    let mut word_start = true;
                    for ch in name.chars() {
                        if ch.is_ascii_alphanumeric() {
                            if word_start {
                                out.push(ch.to_ascii_uppercase());
                                word_start = false;
                            } else {
                                out.push(ch);
                            }
                        } else {
                            out.push(ch);
                            word_start = true;
                        }
                    }
                }
                _ => out.push_str(name),
            },
            _ => match print_case {
                "DOWNCASE" => {
                    for ch in name.chars() {
                        out.push(ch.to_ascii_lowercase());
                    }
                }
                "CAPITALIZE" => {
                    let mut word_start = true;
                    for ch in name.chars() {
                        if ch.is_ascii_alphanumeric() {
                            if word_start {
                                out.push(ch);
                                word_start = false;
                            } else {
                                out.push(ch.to_ascii_lowercase());
                            }
                        } else {
                            out.push(ch);
                            word_start = true;
                        }
                    }
                }
                _ => out.push_str(name),
            },
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn fmt_symbol_with_vars(
        &self,
        sym: SymbolId,
        out: &mut String,
        escape: bool,
        base: u32,
        rt_case: &str,
        print_case: &str,
        gensym: bool,
        cur_pkg: rucl_core::PackageId,
    ) {
        let is_kw = self.heap.symbols.is_keyword(sym);
        let is_un = self.heap.symbols.is_uninterned(sym);
        let name = self.heap.symbols.name(sym);
        if escape {
            if is_kw {
                out.push(':');
            } else if is_un {
                if gensym {
                    out.push_str("#:");
                }
            } else if self
                .heap
                .symbols
                .find_symbol_with_status(cur_pkg, name)
                .is_none_or(|(id, _)| id != sym)
            {
                let home_pkg = self.heap.symbols.get(sym).package;
                if home_pkg.0 == u32::MAX || self.heap.symbols.is_package_deleted(home_pkg) {
                    if gensym {
                        out.push_str("#:");
                    }
                } else {
                    let pkg_name = self.heap.symbols.package_name(home_pkg);
                    Self::fmt_symbol_token(out, pkg_name, true, base, rt_case, print_case);
                    let is_ext = matches!(
                        self.heap.symbols.find_symbol_with_status(home_pkg, name),
                        Some((id, rucl_core::SymbolStatus::External)) if id == sym
                    );
                    out.push_str(if is_ext { ":" } else { "::" });
                }
            }
        }
        Self::fmt_symbol_token(out, name, escape, base, rt_case, print_case);
    }

    fn collect_circle_counts(
        &self,
        val: Value,
        gensym: bool,
        counts: &mut HashMap<u64, u32>,
        depth: usize,
    ) {
        if depth > 256 {
            return;
        }
        if let Some(sr) = val.as_symbol_raw() {
            if gensym && self.heap.symbols.is_uninterned(SymbolId(sr)) {
                let c = counts.entry(val.0).or_insert(0);
                *c += 1;
            }
            return;
        }
        if let Some(cid) = val.as_cons() {
            let c = counts.entry(val.0).or_insert(0);
            *c += 1;
            if *c == 1 {
                self.collect_circle_counts(self.heap.conses.car(cid), gensym, counts, depth + 1);
                self.collect_circle_counts(self.heap.conses.cdr(cid), gensym, counts, depth + 1);
            }
            return;
        }
        if let Some((sub, v_idx)) = val.as_vector()
            && matches!(sub, 0 | 4 | 5)
            && self.heap.hash_table_id(val).is_none()
            && !self.is_readtable_val(val)
            && self.stream_compound_kind(val).is_none()
        {
            let c = counts.entry(val.0).or_insert(0);
            *c += 1;
            if *c == 1 && sub == 0
                && let Some(SpecializedVector::General(elems)) = self.heap.vectors.get(v_idx as usize)
            {
                let limit = if self.heap.vector_dimensions(val).is_some() {
                    elems.len()
                } else {
                    self.heap.vector_active_len(val).unwrap_or(elems.len())
                };
                for &e in &elems[..limit.min(elems.len())] {
                    self.collect_circle_counts(e, gensym, counts, depth + 1);
                }
            }
            return;
        }
        if let Some(struct_cid) = self
            .heap
            .symbols
            .find_in(self.heap.symbols.cl_pkg, "STRUCTURE-OBJECT")
            .and_then(|s| self.class_by_name.get(&s).copied())
            && let Some((cid, inst_idx)) = self.instance_class_and_idx(val)
            && cid != struct_cid
            && self.classes[cid.0 as usize].cpl.contains(&struct_cid)
        {
            let c = counts.entry(val.0).or_insert(0);
            *c += 1;
            if *c == 1
                && let Some(slot_vals) = self.heap.instances.get(inst_idx as usize)
            {
                for &sv in slot_vals {
                    self.collect_circle_counts(sv, gensym, counts, depth + 1);
                }
            }
        }
    }

    fn emit_circle_prefix(out: &mut String, val: Value, ctx: &mut PrintContext<'_>) -> bool {
        use std::fmt::Write as _;
        if ctx.circle_mode == CircleMode::Detect
            && ctx.shared_counts.get(&val.0).copied().unwrap_or(0) >= 2
        {
            if let Some(&lbl) = ctx.assigned_labels.get(&val.0) {
                let _ = write!(out, "#{lbl}#");
                return true;
            }
            ctx.next_label += 1;
            let lbl = ctx.next_label;
            ctx.assigned_labels.insert(val.0, lbl);
            let _ = write!(out, "#{lbl}=");
        }
        false
    }

    #[allow(clippy::too_many_arguments)]
    fn fmt_array_dims(
        &self,
        elems: &[Value],
        dims: &[usize],
        offset: usize,
        depth: usize,
        out: &mut String,
        ctx: &mut PrintContext<'_>,
    ) {
        if let Some(max) = ctx.level
            && depth >= max
        {
            out.push('#');
            return;
        }
        if dims.is_empty() {
            let elem = elems.get(offset).copied().unwrap_or(Value::NIL);
            self.fmt_with_print_vars(elem, out, ctx, depth);
            return;
        }
        let dim = dims[0];
        let stride: usize = dims[1..].iter().product();
        out.push('(');
        for i in 0..dim {
            if i > 0 {
                out.push(' ');
            }
            if ctx.length.is_some_and(|max| i >= max) {
                out.push_str("...");
                break;
            }
            if dims.len() == 1 {
                let elem = elems.get(offset + i).copied().unwrap_or(Value::NIL);
                self.fmt_with_print_vars(elem, out, ctx, depth + 1);
            } else {
                self.fmt_array_dims(
                    elems,
                    &dims[1..],
                    offset + i * stride,
                    depth + 1,
                    out,
                    ctx,
                );
            }
        }
        out.push(')');
    }

    fn fmt_f64_array_dims(
        f_items: &[f64],
        dims: &[usize],
        offset: usize,
        depth: usize,
        out: &mut String,
        ctx: &mut PrintContext<'_>,
    ) {
        use std::fmt::Write as _;
        if let Some(max) = ctx.level
            && depth >= max
        {
            out.push('#');
            return;
        }
        if dims.is_empty() {
            let f = f_items.get(offset).copied().unwrap_or(0.0);
            if f.fract() == 0.0 {
                let _ = write!(out, "{f:.1}");
            } else {
                let _ = write!(out, "{f}");
            }
            return;
        }
        let dim = dims[0];
        let stride: usize = dims[1..].iter().product();
        out.push('(');
        for i in 0..dim {
            if i > 0 {
                out.push(' ');
            }
            if ctx.length.is_some_and(|max| i >= max) {
                out.push_str("...");
                break;
            }
            if dims.len() == 1 {
                let f = f_items.get(offset + i).copied().unwrap_or(0.0);
                if f.fract() == 0.0 {
                    let _ = write!(out, "{f:.1}");
                } else {
                    let _ = write!(out, "{f}");
                }
            } else {
                Self::fmt_f64_array_dims(
                    f_items,
                    &dims[1..],
                    offset + i * stride,
                    depth + 1,
                    out,
                    ctx,
                );
            }
        }
        out.push(')');
    }

    fn vector_elements_for_print(&self, val: Value, v_idx: u32, is_multidim: bool) -> Option<Vec<Value>> {
        let vec_ref = self.heap.vectors.get(v_idx as usize)?;
        Some(match vec_ref {
            SpecializedVector::General(items) => {
                let limit = if is_multidim {
                    items.len()
                } else {
                    self.heap.vector_active_len(val).unwrap_or(items.len())
                };
                items[..limit.min(items.len())].to_vec()
            }
            SpecializedVector::F64(items) => {
                let limit = if is_multidim {
                    items.len()
                } else {
                    self.heap.vector_active_len(val).unwrap_or(items.len())
                };
                let _ = limit;
                return None;
            }
            SpecializedVector::I32(items) => {
                let limit = if is_multidim {
                    items.len()
                } else {
                    self.heap.vector_active_len(val).unwrap_or(items.len())
                };
                items[..limit.min(items.len())]
                    .iter()
                    .map(|&n| Value::from_fixnum(i64::from(n)))
                    .collect()
            }
            SpecializedVector::U8(items) => {
                let limit = if is_multidim {
                    items.len()
                } else {
                    self.heap.vector_active_len(val).unwrap_or(items.len())
                };
                items[..limit.min(items.len())]
                    .iter()
                    .map(|&n| Value::from_fixnum(i64::from(n)))
                    .collect()
            }
            SpecializedVector::String(s) => s.chars().map(Value::from_char).collect(),
        })
    }

    fn fmt_with_print_vars(
        &self,
        val: Value,
        out: &mut String,
        ctx: &mut PrintContext<'_>,
        depth: usize,
    ) {
        if (ctx.circle_mode == CircleMode::Off && depth > 64) || out.len() > 65_536 {
            out.push_str("...");
            return;
        }
        if self.heap.is_integer(val)
            && let Some(n) = self.heap.get_bigint(val)
        {
            let show_radix = ctx.radix_mode == RadixMode::Show;
            if ctx.base != 10 || show_radix {
                let neg = n.is_negative();
                let digits = n.abs().to_radix_string(ctx.base, true);
                if show_radix {
                    match ctx.base {
                        10 => {
                            if neg {
                                out.push('-');
                            }
                            out.push_str(&digits);
                            out.push('.');
                        }
                        2 => {
                            out.push_str("#b");
                            if neg {
                                out.push('-');
                            }
                            out.push_str(&digits);
                        }
                        8 => {
                            out.push_str("#o");
                            if neg {
                                out.push('-');
                            }
                            out.push_str(&digits);
                        }
                        16 => {
                            out.push_str("#x");
                            if neg {
                                out.push('-');
                            }
                            out.push_str(&digits);
                        }
                        b => {
                            out.push('#');
                            out.push_str(&b.to_string());
                            out.push('r');
                            if neg {
                                out.push('-');
                            }
                            out.push_str(&digits);
                        }
                    }
                } else {
                    if neg {
                        out.push('-');
                    }
                    out.push_str(&digits);
                }
                return;
            }
            out.push_str(&n.to_string());
            return;
        }
        if let Some((num, den)) = self.heap.get_ratio_big(val) {
            let neg = num.is_negative();
            let ns = num.abs().to_radix_string(ctx.base, true);
            let ds = den.to_radix_string(ctx.base, true);
            if ctx.radix_mode == RadixMode::Show && ctx.base != 10 {
                match ctx.base {
                    2 => out.push_str("#b"),
                    8 => out.push_str("#o"),
                    16 => out.push_str("#x"),
                    b => {
                        out.push('#');
                        out.push_str(&b.to_string());
                        out.push('r');
                    }
                }
            }
            if neg {
                out.push('-');
            }
            out.push_str(&ns);
            out.push('/');
            out.push_str(&ds);
            return;
        }
        if let Some((r, im)) = self.heap.get_complex(val) {
            out.push_str("#C(");
            self.fmt_with_print_vars(r, out, ctx, depth + 1);
            out.push(' ');
            self.fmt_with_print_vars(im, out, ctx, depth + 1);
            out.push(')');
            return;
        }
        if let Some(raw_sym) = val.as_symbol_raw() {
            let sym = SymbolId(raw_sym);
            if ctx.escape && ctx.gensym && self.heap.symbols.is_uninterned(sym)
                && Self::emit_circle_prefix(out, val, ctx)
            {
                return;
            }
            let rt_case = self.readtable_case_name();
            let cur_pkg = self.current_package_id();
            self.fmt_symbol_with_vars(
                sym,
                out,
                ctx.escape,
                ctx.base,
                &rt_case,
                ctx.print_case,
                ctx.gensym,
                cur_pkg,
            );
            return;
        }
        if val.is_cons() {
            if let Some(max) = ctx.level
                && depth >= max
            {
                out.push('#');
                return;
            }
            if Self::emit_circle_prefix(out, val, ctx) {
                return;
            }
            if ctx.active.contains(&val.0) {
                out.push_str("...");
                return;
            }
            out.push('(');
            let saved_active = ctx.active.len();
            let mut cur = val;
            let mut first = true;
            let mut steps = 0usize;
            while let Some(cid) = cur.as_cons() {
                if !first
                    && (ctx.active.contains(&cur.0)
                        || (ctx.circle_mode == CircleMode::Detect
                            && ctx.shared_counts.get(&cur.0).copied().unwrap_or(0) >= 2))
                {
                    if ctx.length.is_some_and(|max| steps >= max) {
                        out.push_str(" ...");
                    } else {
                        out.push_str(" . ");
                        self.fmt_with_print_vars(cur, out, ctx, depth + 1);
                    }
                    cur = Value::NIL;
                    break;
                }
                if !first {
                    out.push(' ');
                }
                if ctx.length.is_some_and(|max| steps >= max) {
                    out.push_str("...");
                    cur = Value::NIL;
                    break;
                }
                first = false;
                ctx.active.push(cur.0);
                self.fmt_with_print_vars(self.heap.conses.car(cid), out, ctx, depth + 1);
                cur = self.heap.conses.cdr(cid);
                steps += 1;
                if steps > 256 || out.len() > 65_536 {
                    out.push_str(" ...");
                    cur = Value::NIL;
                    break;
                }
            }
            if !cur.is_nil() {
                if ctx.length.is_some_and(|max| steps >= max) {
                    if !first {
                        out.push(' ');
                    }
                    out.push_str("...");
                } else {
                    out.push_str(" . ");
                    self.fmt_with_print_vars(cur, out, ctx, depth + 1);
                }
            }
            ctx.active.truncate(saved_active);
            out.push(')');
            return;
        }
        if val.as_vector().is_some()
            && self.is_real_str(val)
            && Self::emit_circle_prefix(out, val, ctx)
        {
            return;
        }
        if let Some((5, _)) = val.as_vector() {
            if ctx.array_detail == ArrayDetail::Summary {
                out.push_str("#<BIT-VECTOR>");
                return;
            }
            if Self::emit_circle_prefix(out, val, ctx) {
                return;
            }
            self.heap.prin1_into(val, out);
            return;
        }
        if let Some((0, v_idx)) = val.as_vector()
            && self.heap.hash_table_id(val).is_none()
            && !self.is_readtable_val(val)
            && self.stream_compound_kind(val).is_none()
        {
            let dims_opt = self.heap.vector_dimensions(val).map(<[usize]>::to_vec);
            if let Some(dims) = dims_opt {
                if ctx.array_detail == ArrayDetail::Summary {
                    out.push_str("#<ARRAY>");
                    return;
                }
                if let Some(max) = ctx.level
                    && depth >= max
                {
                    out.push('#');
                    return;
                }
                if Self::emit_circle_prefix(out, val, ctx) {
                    return;
                }
                if ctx.active.contains(&val.0) {
                    out.push_str("...");
                    return;
                }
                ctx.active.push(val.0);
                use std::fmt::Write as _;
                let _ = write!(out, "#{}A", dims.len());
                if let Some(elems) = self.vector_elements_for_print(val, v_idx, true) {
                    if dims.is_empty() {
                        self.fmt_with_print_vars(
                            elems.first().copied().unwrap_or(Value::NIL),
                            out,
                            ctx,
                            depth + 1,
                        );
                    } else {
                        self.fmt_array_dims(&elems, &dims, 0, depth, out, ctx);
                    }
                } else if let Some(SpecializedVector::F64(f_items)) = self.heap.vectors.get(v_idx as usize) {
                    if dims.is_empty() {
                        Self::fmt_f64_array_dims(f_items, &[], 0, depth + 1, out, ctx);
                    } else {
                        Self::fmt_f64_array_dims(f_items, &dims, 0, depth, out, ctx);
                    }
                }
                ctx.active.pop();
                return;
            }
            if let SpecializedVector::General(elems) = &self.heap.vectors[v_idx as usize] {
                if ctx.array_detail == ArrayDetail::Summary {
                    out.push_str("#<VECTOR>");
                    return;
                }
                if let Some(max) = ctx.level
                    && depth >= max
                {
                    out.push('#');
                    return;
                }
                if Self::emit_circle_prefix(out, val, ctx) {
                    return;
                }
                if ctx.active.contains(&val.0) {
                    out.push_str("#(...)");
                    return;
                }
                ctx.active.push(val.0);
                let limit = self.heap.vector_active_len(val).unwrap_or(elems.len()).min(elems.len());
                let snapshot = elems[..limit].to_vec();
                out.push_str("#(");
                for (i, elem) in snapshot.into_iter().enumerate() {
                    if i > 0 {
                        out.push(' ');
                    }
                    if ctx.length.is_some_and(|max| i >= max) || i >= 256 || out.len() > 65_536 {
                        out.push_str("...");
                        break;
                    }
                    self.fmt_with_print_vars(elem, out, ctx, depth + 1);
                }
                ctx.active.pop();
                out.push(')');
                return;
            }
        }
        if let Some(ns) = self.pathname_to_namestring(val) {
            if ctx.escape {
                out.push_str("#P\"");
                for ch in ns.chars() {
                    if ch == '"' || ch == '\\' {
                        out.push('\\');
                    }
                    out.push(ch);
                }
                out.push('"');
            } else {
                out.push_str(&ns);
            }
            return;
        }
        if let Some((meta_cid, inst_idx)) = val.as_instance()
            && let Some(&target_cid) = self.class_id_by_object.get(&inst_idx)
        {
            let meta_name = self
                .heap
                .symbols
                .name(self.classes[meta_cid.0 as usize].name);
            let target_name = self
                .heap
                .symbols
                .name(self.classes[target_cid.0 as usize].name);
            out.push_str("#<");
            out.push_str(meta_name);
            out.push(' ');
            out.push_str(target_name);
            out.push('>');
            return;
        }
        if let Some(struct_cid) = self
            .heap
            .symbols
            .find_in(self.heap.symbols.cl_pkg, "STRUCTURE-OBJECT")
            .and_then(|s| self.class_by_name.get(&s).copied())
            && let Some((cid, inst_idx)) = self.instance_class_and_idx(val)
            && cid != struct_cid
            && self.classes[cid.0 as usize].cpl.contains(&struct_cid)
        {
            if let Some(max) = ctx.level
                && depth >= max
            {
                out.push('#');
                return;
            }
            if Self::emit_circle_prefix(out, val, ctx) {
                return;
            }
            if ctx.active.contains(&val.0) {
                out.push_str("#S(...)");
                return;
            }
            if ctx.length == Some(0) {
                out.push_str("#S(...)");
                return;
            }
            ctx.active.push(val.0);
            let meta = &self.classes[cid.0 as usize];
            let rt_case = self.readtable_case_name();
            let cur_pkg = self.current_package_id();
            out.push_str("#S(");
            self.fmt_symbol_with_vars(
                meta.name,
                out,
                ctx.escape,
                ctx.base,
                &rt_case,
                ctx.print_case,
                ctx.gensym,
                cur_pkg,
            );
            let slot_vals = self.heap.instances[inst_idx as usize].clone();
            let mut item_idx = 1usize;
            for (i, &(slot_sym, _, _)) in meta.slots.iter().enumerate() {
                if ctx.length.is_some_and(|max| item_idx >= max) || i >= 256 || out.len() > 65_536 {
                    out.push_str(" ...");
                    break;
                }
                out.push_str(" :");
                let sname = self.heap.symbols.name(slot_sym);
                Self::fmt_symbol_token(out, sname, ctx.escape, ctx.base, &rt_case, ctx.print_case);
                item_idx += 1;
                if ctx.length.is_some_and(|max| item_idx >= max) {
                    out.push_str(" ...");
                    break;
                }
                out.push(' ');
                let s_val = slot_vals.get(i).copied().unwrap_or(Value::NIL);
                self.fmt_with_print_vars(s_val, out, ctx, depth + 1);
                item_idx += 1;
            }
            ctx.active.pop();
            out.push(')');
            return;
        }
        if !ctx.escape && let Some(msg) = self.format_condition_str(val) {
            out.push_str(&msg);
            return;
        }
        if ctx.escape {
            self.heap.prin1_into(val, out);
        } else {
            self.heap.princ_into(val, out);
        }
    }

    pub(crate) fn resolve_input_stream_idx(
        &mut self,
        stream_arg: Value,
    ) -> Result<Option<usize>, ControlSignal> {
        let mut resolved = if stream_arg.is_nil() {
            self.heap
                .symbols
                .find_in(self.heap.symbols.cl_pkg, "*STANDARD-INPUT*")
                .map_or(Value::T, |sym| self.heap.symbols.get(sym).value)
        } else if stream_arg == Value::T {
            self.heap
                .symbols
                .find_in(self.heap.symbols.cl_pkg, "*TERMINAL-IO*")
                .map_or(Value::T, |sym| self.heap.symbols.get(sym).value)
        } else {
            stream_arg
        };
        for _ in 0..8 {
            if resolved == Value::T || resolved.is_nil() {
                return Ok(None);
            }
            if let Some(kind) = self.stream_compound_kind(resolved)
                && let Some((_, v_idx)) = resolved.as_vector()
                && let SpecializedVector::General(items) =
                    self.heap.vectors[v_idx as usize].clone()
            {
                match kind {
                    "SYNONYM" => {
                        if let Some(sr) = items.get(2).and_then(|x| x.as_symbol_raw()) {
                            resolved = self.heap.symbols.get(SymbolId(sr)).value;
                            continue;
                        }
                    }
                    "TWO-WAY" | "ECHO" => {
                        if let Some(&in_s) = items.get(2) {
                            resolved = in_s;
                            continue;
                        }
                    }
                    "CONCATENATED" => {
                        if let Some(&list_v) = items.get(2)
                            && let Ok(subs) = self.heap.list_to_vec(list_v)
                        {
                            for sub in subs {
                                if let Some(idx) = self.resolve_input_stream_idx(sub)?
                                    && let SpecializedVector::String(buf) = &self.heap.vectors[idx]
                                    && !buf.is_empty()
                                {
                                    return Ok(Some(idx));
                                }
                            }
                            return Ok(None);
                        }
                    }
                    _ => {}
                }
            }
            break;
        }
        if let Some((1, s_idx)) = resolved.as_vector()
            && matches!(
                self.heap.vectors.get(s_idx as usize),
                Some(SpecializedVector::String(_))
            )
        {
            return Ok(Some(s_idx as usize));
        }
        if self.is_stream_value(resolved) {
            return Ok(None);
        }
        Err(self.make_error("TYPE-ERROR", "Expected an input STREAM", stream_arg))
    }

    pub(crate) fn read_one_from_str(
        &mut self,
        src: &str,
        preserve_whitespace: bool,
    ) -> Result<Option<(Value, usize)>, ControlSignal> {
        let cur_pkg = self.current_package_id();
        self.heap.symbols.current_pkg = cur_pkg;
        let processed: std::borrow::Cow<'_, str> =
            if self.reader_macros.is_empty() && self.dispatch_reader_macros.is_empty() {
                std::borrow::Cow::Borrowed(src)
            } else {
                std::borrow::Cow::Owned(self.preprocess_reader_macros(src)?)
            };
        let mut reader = self.make_reader(&processed);
        let Some(val) = self.read_next_with_vm(&mut reader)? else {
            return Ok(None);
        };
        let mut pos = reader.position();
        if !preserve_whitespace
            && let Some(b) = processed.as_bytes().get(pos)
            && b.is_ascii_whitespace()
            && let Some(ch) = processed[pos..].chars().next()
        {
            pos += ch.len_utf8();
        }
        Ok(Some((val, pos)))
    }

    fn read_os_stream_char(&mut self, target: Value, is_fd: bool) -> Result<Option<char>, ControlSignal> {
        if is_fd {
            self.fd_stream_read_char(target)
        } else {
            self.gray_read_char(target)
        }
    }

    fn unread_os_stream_char(&mut self, target: Value, is_fd: bool, ch: char) -> Result<(), ControlSignal> {
        if is_fd {
            self.fd_stream_unread_char(target, ch);
            Ok(())
        } else {
            self.gray_unread_char(target, ch)
        }
    }

    fn eval_os_stream_read(
        &mut self,
        target: Value,
        is_fd: bool,
        preserve_whitespace: bool,
    ) -> Result<Option<Value>, ControlSignal> {
        let mut buf = String::new();
        let mut first_non_ws = None;
        while let Some(ch) = self.read_os_stream_char(target, is_fd)? {
            if ch == ';' {
                while let Some(c2) = self.read_os_stream_char(target, is_fd)? {
                    if c2 == '\n' {
                        break;
                    }
                }
                continue;
            }
            if !ch.is_whitespace() {
                first_non_ws = Some(ch);
                buf.push(ch);
                break;
            }
        }
        let Some(first) = first_non_ws else {
            return Ok(None);
        };
        if matches!(first, '\'' | '`' | ',' | '#') {
            while let Some(ch) = self.read_os_stream_char(target, is_fd)? {
                buf.push(ch);
                if matches!(ch, '(' | '"') || !matches!(ch, '\'' | '`' | ',' | '@' | '#') {
                    break;
                }
            }
        }
        let last = buf.chars().last().unwrap_or(first);
        if last == '(' {
            let mut depth = 1usize;
            let mut in_string = false;
            let mut escape = false;
            while depth > 0 {
                let Some(ch) = self.read_os_stream_char(target, is_fd)? else {
                    break;
                };
                buf.push(ch);
                if escape {
                    escape = false;
                } else if ch == '\\' {
                    escape = true;
                } else if ch == '"' {
                    in_string = !in_string;
                } else if !in_string {
                    if ch == '(' {
                        depth += 1;
                    } else if ch == ')' {
                        depth -= 1;
                    }
                }
            }
        } else if last == '"' {
            let mut escape = false;
            while let Some(ch) = self.read_os_stream_char(target, is_fd)? {
                buf.push(ch);
                if escape {
                    escape = false;
                } else if ch == '\\' {
                    escape = true;
                } else if ch == '"' {
                    break;
                }
            }
        } else {
            let mut escape = false;
            while let Some(ch) = self.read_os_stream_char(target, is_fd)? {
                if escape {
                    buf.push(ch);
                    escape = false;
                    continue;
                }
                if ch == '\\' {
                    buf.push(ch);
                    escape = true;
                    continue;
                }
                if ch.is_whitespace() || matches!(ch, '(' | ')' | '"' | ';') {
                    if !ch.is_whitespace() || preserve_whitespace {
                        self.unread_os_stream_char(target, is_fd, ch)?;
                    }
                    break;
                }
                buf.push(ch);
            }
        }
        Ok(self
            .read_one_from_str(&buf, preserve_whitespace)?
            .map(|(val, _)| val))
    }

    pub(crate) fn eval_stream_read(
        &mut self,
        args: &[Value],
        preserve_whitespace: bool,
    ) -> Result<Value, ControlSignal> {
        let stream_val = args.first().copied().unwrap_or(Value::NIL);
        let eof_error_p = !args.get(1).is_some_and(|v| v.is_nil());
        let eof_value = args.get(2).copied().unwrap_or(Value::NIL);
        let target = self.resolve_stream_target(stream_val, false);
        if target.as_instance().is_some() {
            let is_fd = self.is_fd_stream(target);
            if is_fd || self.is_gray_stream(target) {
                return match self.eval_os_stream_read(target, is_fd, preserve_whitespace)? {
                    Some(v) => Ok(v),
                    None if eof_error_p => {
                        Err(self.make_error("END-OF-FILE", "End of file in READ", stream_val))
                    }
                    None => Ok(eof_value),
                };
            }
        }
        if let Some(s_idx) = self.resolve_input_stream_idx(stream_val)? {
            let snapshot = match &self.heap.vectors[s_idx] {
                SpecializedVector::String(s) => s.clone(),
                _ => String::new(),
            };
            match self.read_one_from_str(&snapshot, preserve_whitespace)? {
                Some((val, consumed)) => {
                    if let SpecializedVector::String(buf) = &mut self.heap.vectors[s_idx] {
                        let drain_end = consumed.min(buf.len());
                        buf.drain(..drain_end);
                    }
                    return Ok(val);
                }
                None => {
                    if let SpecializedVector::String(buf) = &mut self.heap.vectors[s_idx] {
                        buf.clear();
                    }
                }
            }
        }
        if eof_error_p {
            Err(self.make_error("END-OF-FILE", "End of file in READ", stream_val))
        } else {
            Ok(eof_value)
        }
    }

    /// Parse & evaluate a string of Common Lisp code, returning the last value.
    /// Reads and evaluates form-by-form so `(in-package ...)` and `defpackage`
    /// take effect immediately for subsequent forms in the same file/string!
    pub fn eval_str(&mut self, src: &str) -> Result<Value, ControlSignal> {
        self.eval_str_in_source("<eval>", src)
    }

    /// Parse & evaluate a string of Common Lisp code tagged with a source name for diagnostics & `SB-INTROSPECT`.
    pub fn eval_str_in_source(&mut self, source_name: &str, src: &str) -> Result<Value, ControlSignal> {
        let processed = self.preprocess_reader_macros(src)?;
        self.source_table.add_source(source_name, processed.clone());
        let mut reader = self.make_reader(&processed);
        let mut last = Value::NIL;
        while let Some(form) = self.read_next_with_vm(&mut reader)? {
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
    /// If an error or fuel exhaustion occurs, the VM world is automatically rolled back.
    pub fn eval_sandboxed(
        &mut self,
        src: &str,
        max_steps: u64,
        commit_on_success: bool,
    ) -> Result<Value, ConditionReport> {
        let snap = self.snapshot_vm();
        let prev_fuel = self.fuel_remaining;
        let prev_dbg_flags = self.debug_flags;
        self.debug_flags &= !DEBUG_FLAG_ON_ERROR;
        self.fuel_remaining = Some(max_steps);
        let res = self.eval_str(src);
        self.fuel_remaining = prev_fuel;
        self.debug_flags = prev_dbg_flags;

        match res {
            Ok(val) => {
                if !commit_on_success {
                    self.restore_vm_snapshot(&snap);
                }
                Ok(val)
            }
            Err(sig) => {
                self.restore_vm_snapshot(&snap);
                match sig {
                    ControlSignal::Condition(rep) => Err(rep),
                    other => Err(ConditionReport {
                        condition_type: "CONTROL-ERROR".to_string(),
                        message: other.to_string(),
                        form: src.to_string(),
                        restarts: self.active_restarts.clone(),
                        instance: Value::UNBOUND,
                        handlers_invoked: true,
                        datum_raw: Value::UNBOUND.0,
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
            instance: Value::UNBOUND,
            handlers_invoked: false,
            datum_raw: form.0,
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

    /// Allocate a fresh uninterned symbol using `*GENSYM-COUNTER*`.
    pub(crate) fn gensym_val(&mut self, prefix: &str) -> Value {
        let counter_sym_val = self.heap.symbols.intern_cl("*GENSYM-COUNTER*");
        let counter_sym = SymbolId(counter_sym_val.as_symbol_raw().unwrap_or(0));
        let cur = self
            .heap
            .symbols
            .get(counter_sym)
            .value
            .as_fixnum()
            .unwrap_or(1)
            .max(0);
        self.heap.symbols.get_mut(counter_sym).value = Value::from_fixnum(cur + 1);
        let sym_name = format!("{prefix}{cur}");
        let id = self.heap.symbols.make_symbol(&sym_name);
        Value::from_symbol_raw(id.0)
    }

    pub(crate) fn gensym_val_checked(&mut self, prefix: &str) -> Result<Value, ControlSignal> {
        let counter_sym_val = self.heap.symbols.intern_cl("*GENSYM-COUNTER*");
        let counter_sym = SymbolId(counter_sym_val.as_symbol_raw().unwrap_or(0));
        let cur_val = self.heap.symbols.get(counter_sym).value;
        let Some(cur) = self.heap.get_bigint(cur_val) else {
            return Err(self.make_error(
                "TYPE-ERROR",
                "*GENSYM-COUNTER* must be a non-negative integer",
                cur_val,
            ));
        };
        if cur.is_negative() {
            return Err(self.make_error(
                "TYPE-ERROR",
                "*GENSYM-COUNTER* must be a non-negative integer",
                cur_val,
            ));
        }
        let next = cur.add(&rucl_core::BigInt::one());
        let next_val = self.heap.alloc_bigint(next);
        self.heap.symbols.get_mut(counter_sym).value = next_val;
        let sym_name = format!("{prefix}{cur}");
        let id = self.heap.symbols.make_symbol(&sym_name);
        Ok(Value::from_symbol_raw(id.0))
    }

    /// Parse a function name specifier (`SYM` or `(SETF SYM)`) into `(is_setf, SymbolId)`.
    pub(crate) fn parse_fn_specifier(&self, val: Value) -> Option<(bool, SymbolId)> {
        if let Some(s) = val.as_symbol_raw() {
            return Some((false, SymbolId(s)));
        }
        let cid = val.as_cons()?;
        let head = self.heap.conses.car(cid).as_symbol_raw()?;
        if self.heap.symbols.name(SymbolId(head)) != "SETF" {
            return None;
        }
        let tail = self.heap.conses.cdr(cid).as_cons()?;
        if !self.heap.conses.cdr(tail).is_nil() {
            return None;
        }
        let base_raw = self.heap.conses.car(tail).as_symbol_raw()?;
        Some((true, SymbolId(base_raw)))
    }

    /// Parse `(SETF sym)` function name specifier into `Some(sym)`.
    #[inline]
    pub(crate) fn parse_setf_fn_name(&self, val: Value) -> Option<SymbolId> {
        self.parse_fn_specifier(val)
            .filter(|&(is_setf, _)| is_setf)
            .map(|(_, sym)| sym)
    }

    /// Perform at most one macroexpansion step, returning `(expanded_form, did_expand)`.
    pub fn macroexpand_1_step(
        &mut self,
        form: Value,
        env: &mut LexicalEnv,
    ) -> Result<(Value, bool), ControlSignal> {
        if let Some(sym_raw) = form.as_symbol_raw() {
            let sym = SymbolId(sym_raw);
            if let Some(exp) = env
                .lookup_symbol_macro(sym)
                .or_else(|| self.global_symbol_macros.get(&sym).copied())
            {
                return Ok((exp, true));
            }
        }
        if let Some(cid) = form.as_cons() {
            let head = self.heap.conses.car(cid);
            if let Some(sym_raw) = head.as_symbol_raw() {
                let sym = SymbolId(sym_raw);
                let entry = self.heap.symbols.get(sym);
                if entry.is_macro && entry.function != Value::UNBOUND {
                    let macro_fn = entry.function;
                    let arg_datum = self.heap.conses.cdr(cid);
                    let expanded = self.invoke_macro_expander(macro_fn, form, arg_datum, env)?;
                    self.source_table
                        .propagate_macro_span(&self.heap, form, expanded, sym);
                    return Ok((expanded, true));
                }
                if entry.package == self.heap.symbols.cl_pkg
                    && self.heap.symbols.name(sym) == "LOOP"
                    && env.lookup_func(sym).is_none()
                {
                    let tail = self.heap.conses.cdr(cid);
                    let expanded = loop_expander::LoopExpander::expand(self, tail, form)?;
                    self.source_table
                        .propagate_macro_span(&self.heap, form, expanded, sym);
                    return Ok((expanded, true));
                }
            }
        }
        Ok((form, false))
    }

    /// Expand macros at top level (`macroexpand-1` loop).
    pub fn macroexpand(
        &mut self,
        mut form: Value,
        env: &mut LexicalEnv,
    ) -> Result<Value, ControlSignal> {
        loop {
            let (next, expanded) = self.macroexpand_1_step(form, env)?;
            if !expanded {
                return Ok(next);
            }
            form = next;
        }
    }

    fn invoke_macro_expander(
        &mut self,
        macro_fn: Value,
        whole_form: Value,
        arg_datum: Value,
        caller_env: &mut LexicalEnv,
    ) -> Result<Value, ControlSignal> {
        match macro_fn.as_function() {
            Some((0, idx)) => {
                let c_idx = idx as usize;
                let closure_name = self.closures[c_idx].name;
                let params = Rc::clone(&self.closures[c_idx].params);
                let closure_body = Rc::clone(&self.closures[c_idx].body);
                let mut call_env = self.closures[c_idx].env.clone();
                let mut dynamic_restores = Vec::new();
                self.bind_destructuring_value(
                    &params,
                    arg_datum,
                    Some(whole_form),
                    &mut call_env,
                    &mut dynamic_restores,
                    whole_form,
                )?;
                self.exec_closure_body(closure_name, &closure_body, &mut call_env, dynamic_restores)
            }
            Some((4, idx)) => {
                if let NativeClosure::ModifyMacro { fn_sym, params } =
                    self.native_closures[idx as usize].clone()
                {
                    return self
                        .expand_modify_macro(fn_sym, &params, arg_datum, whole_form, caller_env);
                }
                let raw_args = self
                    .heap
                    .list_to_vec(arg_datum)
                    .map_err(|m| self.make_error("PROGRAM-ERROR", &m, whole_form))?;
                self.apply_function(macro_fn, &raw_args, caller_env)
            }
            _ => {
                let raw_args = self
                    .heap
                    .list_to_vec(arg_datum)
                    .map_err(|m| self.make_error("PROGRAM-ERROR", &m, whole_form))?;
                self.apply_function(macro_fn, &raw_args, caller_env)
            }
        }
    }

    fn exec_closure_body(
        &mut self,
        closure_name: Option<SymbolId>,
        closure_body: &[Value],
        call_env: &mut LexicalEnv,
        dynamic_restores: Vec<(SymbolId, Value)>,
    ) -> Result<Value, ControlSignal> {
        let saved_t0_roots = self.tier0_root_cells.len();
        for (_, rc) in call_env.var_entries() {
            self.tier0_root_cells.push(Rc::clone(rc));
        }
        let res = self.eval_body(closure_body, call_env);
        self.tier0_root_cells.truncate(saved_t0_roots);
        for (sym, old_val) in dynamic_restores.into_iter().rev() {
            self.heap.symbols.get_mut(sym).value = old_val;
        }
        match res {
            Ok(v) => Ok(v),
            Err(ControlSignal::ReturnFrom { name, value }) if closure_name == Some(name) => {
                Ok(value)
            }
            Err(other) => Err(other),
        }
    }

    /// Core evaluator supporting all 25 ANSI Common Lisp Special Operators + Macros + Function Calls.
    pub fn eval(&mut self, mut form: Value, env: &mut LexicalEnv) -> Result<Value, ControlSignal> {
        #[cfg(debug_assertions)]
        const MAX_EVAL_DEPTH: usize = 120;
        #[cfg(not(debug_assertions))]
        const MAX_EVAL_DEPTH: usize = 1000;
        if self.eval_depth >= MAX_EVAL_DEPTH {
            return Err(self.make_error(
                "STORAGE-CONDITION",
                "Evaluation stack depth exceeded",
                form,
            ));
        }
        let saved_root_vals = self.tier0_root_vals.len();
        if form.as_cons().is_some_and(|c| c.is_nursery) {
            let cons_spans = &mut self.source_table.cons_spans;
            form = self
                .heap
                .conses
                .promote_subtree_to_old_with(form, &mut |n_idx, old_idx| {
                    let n_cid = rucl_core::ConsId {
                        index: n_idx,
                        is_nursery: true,
                    };
                    if let Some(sp) = cons_spans.remove(&n_cid) {
                        cons_spans.insert(
                            rucl_core::ConsId {
                                index: old_idx,
                                is_nursery: false,
                            },
                            sp,
                        );
                    }
                });
            self.tier0_root_vals.push(form);
        }
        let stepped = if self.debug_flags != 0 && self.step_state.active {
            self.maybe_step_before_eval(form)?;
            self.step_state.depth += 1;
            true
        } else {
            false
        };
        self.eval_depth += 1;
        let res = self.eval_inner(form, env);
        self.eval_depth -= 1;
        if stepped {
            self.step_state.depth = self.step_state.depth.saturating_sub(1);
        }
        self.tier0_root_vals.truncate(saved_root_vals);
        res
    }

    fn eval_inner(&mut self, form: Value, env: &mut LexicalEnv) -> Result<Value, ControlSignal> {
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
                // If NOT proclaimed or locally declared special, check lexical environment and symbol-macros first
                if !(entry.is_special || env.is_locally_special(sym)) {
                    if let Some(val) = env.lookup_var(sym) {
                        return Ok(val);
                    }
                    if let Some(exp) = env
                        .lookup_symbol_macro(sym)
                        .or_else(|| self.global_symbol_macros.get(&sym).copied())
                    {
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
                if op_kind.is_some() {
                    return self.eval_special_op(op_kind, sym, tail, env, form);
                }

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
            Tag::Unbound => Err(self.make_error("UNBOUND-VALUE", "Encountered #<UNBOUND>", form)),
        }
    }

    #[inline(never)]
    fn eval_special_op(
        &mut self,
        op_kind: Option<SpecialOp>,
        sym: SymbolId,
        tail: Value,
        env: &mut LexicalEnv,
        form: Value,
    ) -> Result<Value, ControlSignal> {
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
                    return Err(self.make_error("PROGRAM-ERROR", "Expected proper list", form));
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
                    return Err(self.make_error("PROGRAM-ERROR", "Expected proper list", form));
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
                    return Err(self.make_error("PROGRAM-ERROR", "Expected proper list", form));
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
            Some(SpecialOp::Dolist) => self.eval_dolist(tail, env, form),
            Some(SpecialOp::Dotimes) => self.eval_dotimes(tail, env, form),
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
                    return Err(self.make_error("PROGRAM-ERROR", "THE requires 2 arguments", form));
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
            Some(SpecialOp::SymbolMacrolet) => self.eval_symbol_macrolet(tail, env, form),
            Some(SpecialOp::DefineSymbolMacro) => {
                let args = self
                    .heap
                    .list_to_vec(tail)
                    .map_err(|e| self.make_error("PROGRAM-ERROR", &e, form))?;
                if args.len() != 2 {
                    return Err(self.make_error(
                        "PROGRAM-ERROR",
                        "DEFINE-SYMBOL-MACRO expects 2 arguments (name expansion)",
                        form,
                    ));
                }
                let Some(sym_raw) = args[0].as_symbol_raw() else {
                    return Err(self.make_error(
                        "TYPE-ERROR",
                        "DEFINE-SYMBOL-MACRO name must be a symbol",
                        args[0],
                    ));
                };
                let sym = SymbolId(sym_raw);
                if self.heap.symbols.get(sym).is_special || self.heap.symbols.get(sym).is_constant {
                    return Err(self.make_error(
                        "PROGRAM-ERROR",
                        "Cannot define symbol macro for special or constant symbol",
                        args[0],
                    ));
                }
                self.global_symbol_macros.insert(sym, args[1]);
                Ok(args[0])
            }
            Some(SpecialOp::Block) => self.eval_block(tail, env, form),
            Some(SpecialOp::ReturnFrom) => self.eval_return_from(tail, env, form),
            Some(SpecialOp::Tagbody) => self.eval_tagbody(tail, env, form),
            Some(SpecialOp::Go) => self.eval_go(tail, form),
            Some(SpecialOp::Catch) => self.eval_catch(tail, env, form),
            Some(SpecialOp::Throw) => self.eval_throw(tail, env, form),
            Some(SpecialOp::UnwindProtect) => self.eval_unwind_protect(tail, env, form),
            Some(SpecialOp::MultipleValueCall) => self.eval_multiple_value_call(tail, env, form),
            Some(SpecialOp::MultipleValueProg1) => self.eval_multiple_value_prog1(tail, env, form),
            Some(SpecialOp::MultipleValueBind) => self.eval_multiple_value_bind(tail, env, form),
            Some(SpecialOp::MultipleValueSetq) => self.eval_multiple_value_setq(tail, env, form),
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
            Some(SpecialOp::WithSlots) => self.eval_with_slots(tail, env, form),
            Some(SpecialOp::WithInputFromString) => {
                self.eval_with_input_from_string(tail, env, form)
            }
            Some(SpecialOp::WithOutputToString) => self.eval_with_output_to_string(tail, env, form),
            Some(SpecialOp::WithOpenFile) => self.eval_with_open_file(tail, env, form),
            Some(SpecialOp::Progv) => self.eval_progv(tail, env, form),
            Some(SpecialOp::HandlerCase) => self.eval_handler_case(tail, env, form),
            Some(SpecialOp::HandlerBind) => self.eval_handler_bind(tail, env, form),
            Some(SpecialOp::IgnoreErrors) => {
                let args = self
                    .heap
                    .list_to_vec(tail)
                    .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
                let err_sym = self.heap.symbols.intern_cl("ERROR");
                let saved_hc = self.active_handler_case_types.len();
                let saved_hs = self.handler_stack.len();
                self.active_handler_case_types.push(err_sym);
                self.handler_stack.push(ActiveHandler {
                    type_spec: err_sym,
                    func: Value::NIL,
                    is_handler_case: true,
                });
                let body_res = self.eval_body(&args, env);
                self.active_handler_case_types.truncate(saved_hc);
                self.handler_stack.truncate(saved_hs);
                match body_res {
                    Ok(v) => Ok(v),
                    Err(ControlSignal::Condition(rep)) => {
                        if self.condition_matches_type(&rep, err_sym)? {
                            self.debug_unwinding = false;
                            let cond_val = self.condition_value_for_report(&rep);
                            self.multiple_values = vec![Value::NIL, cond_val];
                            Ok(Value::NIL)
                        } else {
                            Err(ControlSignal::Condition(rep))
                        }
                    }
                    Err(other) => Err(other),
                }
            }
            Some(SpecialOp::RestartCase) => self.eval_restart_case(tail, env, form),
            Some(SpecialOp::RestartBind) => self.eval_restart_bind(tail, env, form),
            Some(SpecialOp::WithSimpleRestart) => self.eval_with_simple_restart(tail, env, form),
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
            Some(SpecialOp::Psetq) => self.eval_psetf(tail, env, form),
            Some(SpecialOp::Rotatef) => self.eval_rotatef(tail, env, form),
            Some(SpecialOp::Shiftf) => self.eval_shiftf(tail, env, form),
            Some(SpecialOp::Defstruct) => self.eval_defstruct(tail, env, form),
            Some(SpecialOp::Defclass) => self.eval_defclass(tail, env, form),
            Some(SpecialOp::Defgeneric) => self.eval_defgeneric(tail, env, form),
            Some(SpecialOp::Defmethod) => self.eval_defmethod(tail, env, form),
            Some(SpecialOp::Setf) => self.eval_setf(tail, env, form),
            Some(SpecialOp::Incf) => self.eval_incf_decf(tail, env, 1, form),
            Some(SpecialOp::Decf) => self.eval_incf_decf(tail, env, -1, form),
            Some(SpecialOp::Push) => self.eval_push(tail, env, form),
            Some(SpecialOp::Pop) => self.eval_pop(tail, env, form),
            Some(SpecialOp::Case { exhaustive }) => self.eval_case(tail, env, exhaustive, form),
            Some(SpecialOp::Declaim) => self.eval_declaim(tail),
            Some(SpecialOp::Typecase { exhaustive }) => {
                self.eval_typecase(tail, env, exhaustive, form)
            }
            Some(SpecialOp::Deftype) => self.eval_deftype(tail, env, form),
            Some(SpecialOp::DefineSetfExpander) => self.eval_define_setf_expander(tail, env, form),
            Some(SpecialOp::Defsetf) => self.eval_defsetf(tail, env, form),
            Some(SpecialOp::DefineModifyMacro) => self.eval_define_modify_macro(tail, form),
            Some(SpecialOp::DefineCompilerMacro) => {
                self.eval_define_compiler_macro(tail, env, form)
            }
            Some(SpecialOp::DefineConstant) => {
                if self.heap.symbols.get(sym).is_macro {
                    let expanded = self.macroexpand(form, env)?;
                    self.eval(expanded, env)
                } else {
                    self.eval_define_constant(tail, env, form)
                }
            }
            Some(SpecialOp::DestructuringBind) => self.eval_destructuring_bind(tail, env, form),
            Some(SpecialOp::Defpackage) => self.eval_defpackage(tail, form),
            Some(SpecialOp::InPackage) => self.eval_in_package(tail, form),
            Some(SpecialOp::Assert) => self.eval_assert(tail, env, form),
            Some(SpecialOp::DoSymbols { mode }) => self.eval_do_symbols(tail, env, mode, form),
            Some(SpecialOp::Trace) => self.eval_trace(tail, form),
            Some(SpecialOp::Untrace) => self.eval_untrace(tail, form),
            Some(SpecialOp::Step) => self.eval_step(tail, env, form),
            None => unreachable!(),
        }
    }

    fn eval_declaim(&mut self, tail: Value) -> Result<Value, ControlSignal> {
        let clauses = self
            .heap
            .list_to_vec(tail)
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, tail))?;
        for clause in clauses {
            self.process_declaration_clause(clause);
        }
        Ok(Value::NIL)
    }

    fn eval_dolist(
        &mut self,
        tail: Value,
        env: &mut LexicalEnv,
        form: Value,
    ) -> Result<Value, ControlSignal> {
        let (var_sym, list_expr, result_form, body) = self.unpack_loop_header(tail, form)?;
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
            return Err(self.make_error("TYPE-ERROR", "Expected proper list", list_val));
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

    fn eval_dotimes(
        &mut self,
        tail: Value,
        env: &mut LexicalEnv,
        form: Value,
    ) -> Result<Value, ControlSignal> {
        let (var_sym, count_expr, result_form, body) = self.unpack_loop_header(tail, form)?;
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

    fn eval_symbol_macrolet(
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

    fn eval_multiple_value_setq(
        &mut self,
        tail: Value,
        env: &mut LexicalEnv,
        form: Value,
    ) -> Result<Value, ControlSignal> {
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

    fn eval_with_slots(
        &mut self,
        tail: Value,
        env: &mut LexicalEnv,
        form: Value,
    ) -> Result<Value, ControlSignal> {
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

    fn eval_with_input_from_string(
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
                "WITH-INPUT-FROM-STRING requires a binding spec",
                form,
            ));
        }
        let spec = self
            .heap
            .list_to_vec(args[0])
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, args[0]))?;
        if spec.len() < 2 {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                "WITH-INPUT-FROM-STRING spec requires (var string)",
                args[0],
            ));
        }
        let stream_sym = SymbolId(spec[0].as_symbol_raw().unwrap_or(0));
        let str_val = self.eval(spec[1], env)?;
        let full_s = self.heap.get_str(str_val).ok_or_else(|| {
            self.make_error("TYPE-ERROR", "WITH-INPUT-FROM-STRING expects a STRING", str_val)
        })?;
        let chars: Vec<char> = full_s.chars().collect();
        let mut start_idx = 0usize;
        let mut end_idx = chars.len();
        let mut index_place: Option<Value> = None;
        let mut i = 2usize;
        while i + 1 < spec.len() {
            let kw = spec[i];
            let val_form = spec[i + 1];
            match self.designator_str(kw).as_str() {
                "START" => {
                    let v = self.eval(val_form, env)?;
                    start_idx = v
                        .as_fixnum()
                        .filter(|&n| n >= 0)
                        .ok_or_else(|| self.make_error("TYPE-ERROR", "Invalid :START index", v))?
                        as usize;
                }
                "END" => {
                    let v = self.eval(val_form, env)?;
                    if !v.is_nil() {
                        end_idx = v
                            .as_fixnum()
                            .filter(|&n| n >= 0)
                            .ok_or_else(|| {
                                self.make_error("TYPE-ERROR", "Invalid :END index", v)
                            })? as usize;
                    }
                }
                "INDEX" => {
                    index_place = Some(val_form);
                }
                _ => {
                    let _ = self.eval(val_form, env)?;
                }
            }
            i += 2;
        }
        let s_clamped = start_idx.min(chars.len());
        let e_clamped = end_idx.min(chars.len()).max(s_clamped);
        let init_s: String = chars[s_clamped..e_clamped].iter().collect();
        let init_char_len = e_clamped - s_clamped;
        let stream_idx = self.heap.vectors.len() as u32;
        self.heap.vectors.push(SpecializedVector::String(init_s));
        self.string_stream_modes.insert(stream_idx, 1);
        let stream_val = Value::from_vector(1, stream_idx);
        let body_specials = self.collect_declared_specials(&args[1..]);
        let mut sub_env = env.clone();
        let saved_specials_len = sub_env.local_specials.len();
        let mut dynamic_restores = Vec::new();
        self.bind_var_respecting_special(
            stream_sym,
            stream_val,
            &body_specials,
            &mut sub_env,
            &mut dynamic_restores,
        );
        let res = self.eval_body(&args[1..], &mut sub_env);
        self.string_stream_modes.insert(stream_idx, 3);
        sub_env.local_specials.truncate(saved_specials_len);
        self.restore_dynamic_vars(dynamic_restores);
        let val = res?;
        if let Some(place) = index_place {
            let rem_chars = match &self.heap.vectors[stream_idx as usize] {
                SpecializedVector::String(s) => s.chars().count(),
                _ => 0,
            };
            let consumed = s_clamped + init_char_len.saturating_sub(rem_chars);
            let idx_val = Value::from_fixnum(consumed as i64);
            self.eval_setf_pair(place, idx_val, env)?;
        }
        Ok(val)
    }

    fn eval_with_output_to_string(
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
                "WITH-OUTPUT-TO-STRING requires a binding spec",
                form,
            ));
        }
        let spec = self
            .heap
            .list_to_vec(args[0])
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, args[0]))?;
        if spec.is_empty() {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                "WITH-OUTPUT-TO-STRING spec requires (var)",
                args[0],
            ));
        }
        let stream_sym = SymbolId(spec[0].as_symbol_raw().unwrap_or(0));
        let stream_idx = self.heap.vectors.len() as u32;
        self.heap
            .vectors
            .push(SpecializedVector::String(String::new()));
        self.string_stream_modes.insert(stream_idx, 2);
        let stream_val = Value::from_vector(1, stream_idx);
        let body_specials = self.collect_declared_specials(&args[1..]);
        let mut sub_env = env.clone();
        let saved_specials_len = sub_env.local_specials.len();
        let mut dynamic_restores = Vec::new();
        self.bind_var_respecting_special(
            stream_sym,
            stream_val,
            &body_specials,
            &mut sub_env,
            &mut dynamic_restores,
        );
        let res = self.eval_body(&args[1..], &mut sub_env);
        self.string_stream_modes.insert(stream_idx, 3);
        sub_env.local_specials.truncate(saved_specials_len);
        self.restore_dynamic_vars(dynamic_restores);
        let _ = res?;
        let content = match &self.heap.vectors[stream_idx as usize] {
            SpecializedVector::String(s) => s.clone(),
            _ => String::new(),
        };
        Ok(self.heap.alloc_str(&content))
    }

    fn eval_with_open_file(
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
                "WITH-OPEN-FILE requires a binding spec",
                form,
            ));
        }
        let spec = self
            .heap
            .list_to_vec(args[0])
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, args[0]))?;
        if spec.len() < 2 {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                "WITH-OPEN-FILE spec requires (stream filespec)",
                args[0],
            ));
        }
        let stream_sym = SymbolId(spec[0].as_symbol_raw().unwrap_or(0));
        let path_val = self.eval(spec[1], env)?;
        let orig_pn = self.pathname_from_designator(path_val)?;
        let path_str = self.resolve_pathspec_str(orig_pn)?;
        if path_str.contains('*') || path_str.contains('?') {
            return Err(self.make_error(
                "FILE-ERROR",
                "Wildcard pathnames are not allowed in WITH-OPEN-FILE",
                orig_pn,
            ));
        }
        let resolved_path = self.resolve_default_pathname(std::path::Path::new(&path_str));
        let mut is_output = false;
        let mut if_exists_opt: Option<String> = None;
        let mut if_dne_opt: Option<String> = None;
        for pair in spec[2..].as_chunks::<2>().0 {
            let arg_v = self.eval(pair[1], env)?;
            match self.designator_str(pair[0]).as_str() {
                "DIRECTION" => {
                    let dir = self.designator_str(arg_v);
                    is_output = dir == "OUTPUT" || dir == "IO";
                }
                "IF-EXISTS" => {
                    if arg_v.is_nil() {
                        if_exists_opt = Some("NIL".to_string());
                    } else {
                        if_exists_opt = Some(self.designator_str(arg_v));
                    }
                }
                "IF-DOES-NOT-EXIST" => {
                    if arg_v.is_nil() {
                        if_dne_opt = Some("NIL".to_string());
                    } else {
                        if_dne_opt = Some(self.designator_str(arg_v));
                    }
                }
                _ => {}
            }
        }
        let eff_exists = if_exists_opt.as_deref().unwrap_or("NEW-VERSION");
        let eff_dne = if_dne_opt.as_deref().unwrap_or_else(|| {
            if is_output && eff_exists != "OVERWRITE" && eff_exists != "APPEND" {
                "CREATE"
            } else {
                "ERROR"
            }
        });
        let (stream_val, stream_idx_opt) = if is_output {
            let exists = resolved_path.exists();
            if exists && eff_exists == "NIL" {
                (Value::NIL, None)
            } else if exists && eff_exists == "ERROR" {
                return Err(self.make_error("FILE-ERROR", "File already exists", orig_pn));
            } else if !exists && eff_dne == "NIL" {
                (Value::NIL, None)
            } else if !exists && eff_dne == "ERROR" {
                return Err(self.make_error("FILE-ERROR", "File does not exist", orig_pn));
            } else {
                let initial_buf = if exists && eff_exists == "APPEND" {
                    std::fs::read(&resolved_path)
                        .map(|bytes| {
                            String::from_utf8(bytes).unwrap_or_else(|e| {
                                e.into_bytes().into_iter().map(char::from).collect()
                            })
                        })
                        .unwrap_or_default()
                } else {
                    if !exists {
                        std::fs::write(&resolved_path, b"")
                            .map_err(|e| self.make_error("FILE-ERROR", &e.to_string(), orig_pn))?;
                    }
                    String::new()
                };
                let stream_idx = self.heap.vectors.len() as u32;
                self.heap
                    .vectors
                    .push(SpecializedVector::String(initial_buf));
                self.string_stream_modes.insert(stream_idx, 2);
                self.file_streams
                    .insert(stream_idx, (resolved_path.clone(), true));
                self.file_stream_pathnames.insert(stream_idx, orig_pn);
                (Value::from_vector(1, stream_idx), Some(stream_idx))
            }
        } else {
            let exists = resolved_path.exists();
            if !exists && eff_dne == "NIL" {
                (Value::NIL, None)
            } else if !exists && eff_dne == "CREATE" {
                std::fs::write(&resolved_path, b"")
                    .map_err(|e| self.make_error("FILE-ERROR", &e.to_string(), orig_pn))?;
                let stream_idx = self.heap.vectors.len() as u32;
                self.heap
                    .vectors
                    .push(SpecializedVector::String(String::new()));
                self.string_stream_modes.insert(stream_idx, 1);
                self.file_streams
                    .insert(stream_idx, (resolved_path.clone(), false));
                self.file_stream_pathnames.insert(stream_idx, orig_pn);
                (Value::from_vector(1, stream_idx), Some(stream_idx))
            } else {
                let initial_buf = std::fs::read(&resolved_path)
                    .map(|bytes| {
                        String::from_utf8(bytes).unwrap_or_else(|e| {
                            e.into_bytes().into_iter().map(char::from).collect()
                        })
                    })
                    .map_err(|e| self.make_error("FILE-ERROR", &e.to_string(), orig_pn))?;
                let stream_idx = self.heap.vectors.len() as u32;
                self.heap
                    .vectors
                    .push(SpecializedVector::String(initial_buf));
                self.string_stream_modes.insert(stream_idx, 1);
                self.file_streams
                    .insert(stream_idx, (resolved_path.clone(), false));
                self.file_stream_pathnames.insert(stream_idx, orig_pn);
                (Value::from_vector(1, stream_idx), Some(stream_idx))
            }
        };
        let body_specials = self.collect_declared_specials(&args[1..]);
        let mut sub_env = env.clone();
        let saved_specials_len = sub_env.local_specials.len();
        let mut dynamic_restores = Vec::new();
        self.bind_var_respecting_special(
            stream_sym,
            stream_val,
            &body_specials,
            &mut sub_env,
            &mut dynamic_restores,
        );
        let res = self.eval_body(&args[1..], &mut sub_env);
        sub_env.local_specials.truncate(saved_specials_len);
        self.restore_dynamic_vars(dynamic_restores);
        if let Some(stream_idx) = stream_idx_opt {
            let was_open = self.string_stream_modes.insert(stream_idx, 3) != Some(3);
            if was_open
                && is_output
                && let SpecializedVector::String(s) = &self.heap.vectors[stream_idx as usize]
            {
                std::fs::write(&resolved_path, s)
                    .map_err(|e| self.make_error("FILE-ERROR", &e.to_string(), path_val))?;
            }
        }
        res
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
        let mut args = Vec::with_capacity(count);
        let base_rv = self.tier0_root_vals.len();
        for &af in &arg_forms[..count] {
            let v = match self.eval(af, env) {
                Ok(v) => v,
                Err(e) => {
                    self.tier0_root_vals.truncate(base_rv);
                    return Err(e);
                }
            };
            self.tier0_root_vals.push(v);
        }
        args.extend_from_slice(&self.tier0_root_vals[base_rv..base_rv + count]);
        let res = self.apply_function(func_val, &args, env);
        self.tier0_root_vals.truncate(base_rv);
        res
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

    pub(crate) fn collect_declared_specials(&self, forms: &[Value]) -> Vec<SymbolId> {
        let mut specials = Vec::new();
        let mut idx = 0;
        if forms.len() > 1 && self.heap.get_str(forms[0]).is_some() {
            idx = 1;
        }
        while let Some(&f) = forms.get(idx) {
            let Some(cid) = f.as_cons() else {
                break;
            };
            let Some(s) = self.heap.conses.car(cid).as_symbol_raw() else {
                break;
            };
            if self.heap.symbols.name(SymbolId(s)) != "DECLARE" {
                break;
            }
            if let Ok(specs) = self.heap.list_to_vec(self.heap.conses.cdr(cid)) {
                for spec in specs {
                    if let Ok(parts) = self.heap.list_to_vec(spec)
                        && let Some(head_s) = parts.first().and_then(|v| v.as_symbol_raw())
                        && self.heap.symbols.name(SymbolId(head_s)) == "SPECIAL"
                    {
                        for &sym_val in &parts[1..] {
                            if let Some(sym_raw) = sym_val.as_symbol_raw() {
                                specials.push(SymbolId(sym_raw));
                            }
                        }
                    }
                }
            }
            idx += 1;
        }
        specials
    }

    fn restore_dynamic_vars(&mut self, dynamic_restores: Vec<(SymbolId, Value)>) {
        for (sym, old_val) in dynamic_restores.into_iter().rev() {
            self.heap.symbols.get_mut(sym).value = old_val;
        }
    }

    pub(crate) fn bind_var_respecting_special(
        &mut self,
        sym: SymbolId,
        val: Value,
        body_specials: &[SymbolId],
        env: &mut LexicalEnv,
        dynamic_restores: &mut Vec<(SymbolId, Value)>,
    ) {
        let is_local_special = body_specials.contains(&sym);
        if self.heap.symbols.get(sym).is_special || is_local_special {
            let old_val = self.heap.symbols.get(sym).value;
            dynamic_restores.push((sym, old_val));
            self.heap.symbols.get_mut(sym).value = val;
            if is_local_special {
                env.push_local_special(sym, env.vars.len());
            }
        } else {
            env.bind_var(sym, val);
        }
    }

    pub fn eval_body(
        &mut self,
        forms: &[Value],
        env: &mut LexicalEnv,
    ) -> Result<Value, ControlSignal> {
        let saved_specials_len = env.local_specials.len();
        for sym in self.collect_declared_specials(forms) {
            env.push_local_special(sym, env.vars.len());
        }
        let mut last = Value::NIL;
        for &f in forms {
            // Skip `(declare ...)` declarations inside function/let bodies
            if let Some(cid) = f.as_cons()
                && let Some(s) = self.heap.conses.car(cid).as_symbol_raw()
                && self.heap.symbols.name(SymbolId(s)) == "DECLARE"
            {
                continue;
            }
            match self.eval(f, env) {
                Ok(val) => last = val,
                Err(e) => {
                    env.local_specials.truncate(saved_specials_len);
                    return Err(e);
                }
            }
        }
        env.local_specials.truncate(saved_specials_len);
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
            self.set_symbol_var(sym, val, env)?;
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

        let body_specials = self.collect_declared_specials(&args[1..]);
        let saved_vars_len = env.vars.len();
        let saved_specials_len = env.local_specials.len();
        let mut dynamic_restores: Vec<(SymbolId, Value)> = Vec::new();

        if sequential {
            for b in bindings {
                let (sym, init_expr) = match self.parse_let_binding(b, form) {
                    Ok(pair) => pair,
                    Err(e) => {
                        env.vars.truncate(saved_vars_len);
                        env.local_specials.truncate(saved_specials_len);
                        self.restore_dynamic_vars(dynamic_restores);
                        return Err(e);
                    }
                };
                let val = match self.eval(init_expr, env) {
                    Ok(v) => v,
                    Err(e) => {
                        env.vars.truncate(saved_vars_len);
                        env.local_specials.truncate(saved_specials_len);
                        self.restore_dynamic_vars(dynamic_restores);
                        return Err(e);
                    }
                };
                let is_bound_special =
                    self.heap.symbols.get(sym).is_special || body_specials.contains(&sym);
                if is_bound_special {
                    let old_val = self.heap.symbols.get(sym).value;
                    dynamic_restores.push((sym, old_val));
                    self.heap.symbols.get_mut(sym).value = val;
                    if body_specials.contains(&sym) {
                        env.push_local_special(sym, env.vars.len());
                    }
                } else {
                    env.bind_var(sym, val);
                }
            }
        } else {
            let mut syms = Vec::with_capacity(bindings.len());
            let base_rv = self.tier0_root_vals.len();
            for b in bindings {
                let (sym, init_expr) = match self.parse_let_binding(b, form) {
                    Ok(pair) => pair,
                    Err(e) => {
                        self.tier0_root_vals.truncate(base_rv);
                        return Err(e);
                    }
                };
                let val = match self.eval(init_expr, env) {
                    Ok(v) => v,
                    Err(e) => {
                        self.tier0_root_vals.truncate(base_rv);
                        return Err(e);
                    }
                };
                syms.push(sym);
                self.tier0_root_vals.push(val);
            }
            let evaluated: Vec<(SymbolId, Value)> = syms
                .into_iter()
                .zip(self.tier0_root_vals[base_rv..].iter().copied())
                .collect();
            self.tier0_root_vals.truncate(base_rv);
            for (sym, val) in evaluated {
                if self.heap.symbols.get(sym).is_special || body_specials.contains(&sym) {
                    let old_val = self.heap.symbols.get(sym).value;
                    dynamic_restores.push((sym, old_val));
                    self.heap.symbols.get_mut(sym).value = val;
                } else {
                    env.bind_var(sym, val);
                }
            }
        }
        for sym in &body_specials {
            env.push_local_special(*sym, env.vars.len());
        }

        let saved_t0_roots = self.tier0_root_cells.len();
        for (_, rc) in &env.vars[saved_vars_len..] {
            self.tier0_root_cells.push(Rc::clone(rc));
        }
        let saved_lf_len = if self.debug_flags != 0
            && let Some(LiveFrame::Tier0 { env_vars, .. }) = self.live_frames.last_mut()
        {
            let prev = env_vars.len();
            env_vars.extend(env.vars[saved_vars_len..].iter().map(|(s, rc)| (*s, Rc::clone(rc))));
            Some(prev)
        } else {
            None
        };
        let mut result = self.eval_body(&args[1..], env);
        if self.debug_flags != 0
            && !self.debug_unwinding
            && let Err(ControlSignal::Condition(rep)) = result
        {
            result = self.maybe_debug_condition(rep);
        }
        if let Some(prev) = saved_lf_len
            && let Some(LiveFrame::Tier0 { env_vars, .. }) = self.live_frames.last_mut()
        {
            env_vars.truncate(prev);
        }
        self.tier0_root_cells.truncate(saved_t0_roots);
        env.vars.truncate(saved_vars_len);
        env.local_specials.truncate(saved_specials_len);
        self.restore_dynamic_vars(dynamic_restores);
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
        } else if let Some(base_sym) = self.parse_setf_fn_name(target) {
            if let Some(&setf_fn) = self.setf_functions.get(&base_sym) {
                return Ok(setf_fn);
            }
            Err(self.make_error(
                "UNDEFINED-FUNCTION",
                &format!(
                    "The function (SETF {}) is undefined.",
                    self.heap.symbols.name(base_sym)
                ),
                form,
            ))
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
        self.make_closure_inner(name, lambda_tail, env, false)
    }

    fn make_macro_closure(
        &mut self,
        name: Option<SymbolId>,
        lambda_tail: Value,
        env: &LexicalEnv,
    ) -> Result<Value, ControlSignal> {
        self.make_closure_inner(name, lambda_tail, env, true)
    }

    fn make_closure_inner(
        &mut self,
        name: Option<SymbolId>,
        lambda_tail: Value,
        env: &LexicalEnv,
        destructuring: bool,
    ) -> Result<Value, ControlSignal> {
        self.make_closure_with_opts(name, lambda_tail, env, destructuring, Value::NIL)
    }

    fn make_closure_with_opts(
        &mut self,
        name: Option<SymbolId>,
        lambda_tail: Value,
        env: &LexicalEnv,
        destructuring: bool,
        omitted_default: Value,
    ) -> Result<Value, ControlSignal> {
        let Some(cid) = lambda_tail.as_cons() else {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                "LAMBDA missing parameter list",
                lambda_tail,
            ));
        };
        let params_form = self.heap.conses.car(cid);
        let params = Rc::new(self.parse_lambda_list_with_default(
            params_form,
            destructuring,
            omitted_default,
        )?);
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
            body: Rc::new(body),
            env: env.clone(),
            docstring,
            call_count: 0,
            compiled_bc: None,
            upval_cells: Vec::new(),
        });
        Ok(Value::from_function(0, idx))
    }

    fn parse_param_pattern(
        &mut self,
        pat_form: Value,
        destructuring: bool,
        omitted_default: Value,
    ) -> Result<ParamPattern, ControlSignal> {
        if let Some(s) = pat_form.as_symbol_raw() {
            Ok(ParamPattern::Symbol(SymbolId(s)))
        } else if pat_form.is_cons() && destructuring {
            let sub_ll = self.parse_lambda_list_with_default(pat_form, true, omitted_default)?;
            Ok(ParamPattern::Destructure(Box::new(sub_ll)))
        } else if pat_form.is_nil() && destructuring {
            Ok(ParamPattern::Destructure(Box::default()))
        } else {
            Err(self.make_error("PROGRAM-ERROR", "Invalid parameter pattern", pat_form))
        }
    }

    fn intern_keyword_for_var(
        &mut self,
        pat: &ParamPattern,
        site: Value,
    ) -> Result<SymbolId, ControlSignal> {
        match pat {
            ParamPattern::Symbol(sym) => {
                let kw_name = self.heap.symbols.name(*sym).to_string();
                let kw_val = self
                    .heap
                    .symbols
                    .intern_in(self.heap.symbols.keyword_pkg, &kw_name);
                Ok(kw_val)
            }
            ParamPattern::Destructure(_) => Err(self.make_error(
                "PROGRAM-ERROR",
                "Destructuring &key parameter requires explicit ((keyword pattern) ...) spec",
                site,
            )),
        }
    }

    fn parse_lambda_list(
        &mut self,
        list: Value,
        destructuring: bool,
    ) -> Result<LambdaList, ControlSignal> {
        self.parse_lambda_list_with_default(list, destructuring, Value::NIL)
    }

    fn parse_lambda_list_with_default(
        &mut self,
        list: Value,
        destructuring: bool,
        omitted_default: Value,
    ) -> Result<LambdaList, ControlSignal> {
        if list.is_nil() {
            return Ok(LambdaList::default());
        }
        let mut whole = None;
        let mut environment = None;
        let mut required = Vec::new();
        let mut optional = Vec::new();
        let mut rest: Option<ParamPattern> = None;
        let mut keys = Vec::new();
        let mut has_keys = false;
        let mut allow_other_keys = false;
        let mut aux = Vec::new();

        #[derive(Copy, Clone, PartialEq, Eq)]
        enum Mode {
            Req,
            Opt,
            Rest,
            AfterRest,
            Key,
            Aux,
        }
        let mut mode = Mode::Req;
        let mut cur = list;

        while let Some(cid) = cur.as_cons() {
            let item = self.heap.conses.car(cid);
            cur = self.heap.conses.cdr(cid);

            if let Some(s) = item.as_symbol_raw() {
                let sym = SymbolId(s);
                match self.heap.symbols.name(sym) {
                    "&WHOLE" if destructuring => {
                        let Some(ncid) = cur.as_cons() else {
                            return Err(self.make_error(
                                "PROGRAM-ERROR",
                                "&WHOLE requires a variable name",
                                list,
                            ));
                        };
                        let w_val = self.heap.conses.car(ncid);
                        cur = self.heap.conses.cdr(ncid);
                        let Some(w_raw) = w_val.as_symbol_raw() else {
                            return Err(self.make_error(
                                "PROGRAM-ERROR",
                                "&WHOLE target must be a symbol",
                                w_val,
                            ));
                        };
                        whole = Some(SymbolId(w_raw));
                        continue;
                    }
                    "&ENVIRONMENT" if destructuring => {
                        let Some(ncid) = cur.as_cons() else {
                            return Err(self.make_error(
                                "PROGRAM-ERROR",
                                "&ENVIRONMENT requires a variable name",
                                list,
                            ));
                        };
                        let e_val = self.heap.conses.car(ncid);
                        cur = self.heap.conses.cdr(ncid);
                        let Some(e_raw) = e_val.as_symbol_raw() else {
                            return Err(self.make_error(
                                "PROGRAM-ERROR",
                                "&ENVIRONMENT target must be a symbol",
                                e_val,
                            ));
                        };
                        environment = Some(SymbolId(e_raw));
                        continue;
                    }
                    "&OPTIONAL" => {
                        mode = Mode::Opt;
                        continue;
                    }
                    "&REST" | "&BODY" => {
                        mode = Mode::Rest;
                        continue;
                    }
                    "&KEY" => {
                        has_keys = true;
                        mode = Mode::Key;
                        continue;
                    }
                    "&ALLOW-OTHER-KEYS" => {
                        allow_other_keys = true;
                        continue;
                    }
                    "&AUX" => {
                        mode = Mode::Aux;
                        continue;
                    }
                    _ => {}
                }
            }

            match mode {
                Mode::Req => {
                    let pat = self.parse_param_pattern(item, destructuring, omitted_default)?;
                    required.push(pat);
                }
                Mode::Opt => {
                    if let Some(s) = item.as_symbol_raw() {
                        optional.push(OptionalParam {
                            pattern: ParamPattern::Symbol(SymbolId(s)),
                            default: omitted_default,
                            supplied_p: None,
                        });
                    } else if item.is_cons() {
                        let spec = self
                            .heap
                            .list_to_vec(item)
                            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, item))?;
                        if spec.is_empty() || spec.len() > 3 {
                            return Err(self.make_error(
                                "PROGRAM-ERROR",
                                "Invalid &OPTIONAL parameter spec",
                                item,
                            ));
                        }
                        let pattern =
                            self.parse_param_pattern(spec[0], destructuring, omitted_default)?;
                        let default = spec.get(1).copied().unwrap_or(omitted_default);
                        let supplied_p = spec
                            .get(2)
                            .and_then(|v| v.as_symbol_raw())
                            .filter(|_| !spec[2].is_nil())
                            .map(SymbolId);
                        optional.push(OptionalParam {
                            pattern,
                            default,
                            supplied_p,
                        });
                    } else {
                        return Err(self.make_error(
                            "PROGRAM-ERROR",
                            "Invalid &OPTIONAL parameter spec",
                            item,
                        ));
                    }
                }
                Mode::Rest => {
                    if rest.is_some() {
                        return Err(self.make_error(
                            "PROGRAM-ERROR",
                            "Duplicate &REST/&BODY parameter",
                            item,
                        ));
                    }
                    rest = Some(self.parse_param_pattern(item, destructuring, omitted_default)?);
                    mode = Mode::AfterRest;
                }
                Mode::AfterRest => {
                    return Err(self.make_error(
                        "PROGRAM-ERROR",
                        "Unexpected parameter after &REST/&BODY before lambda-list keyword",
                        item,
                    ));
                }
                Mode::Key => {
                    if let Some(s) = item.as_symbol_raw() {
                        let sym = SymbolId(s);
                        let pat = ParamPattern::Symbol(sym);
                        let kw_sym = self.intern_keyword_for_var(&pat, item)?;
                        keys.push(KeyParam {
                            keyword: kw_sym,
                            pattern: pat,
                            default: omitted_default,
                            supplied_p: None,
                        });
                    } else if item.is_cons() {
                        let spec = self
                            .heap
                            .list_to_vec(item)
                            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, item))?;
                        if spec.is_empty() || spec.len() > 3 {
                            return Err(self.make_error(
                                "PROGRAM-ERROR",
                                "Invalid &KEY parameter spec",
                                item,
                            ));
                        }
                        let (keyword, pattern) = if let Some(s) = spec[0].as_symbol_raw() {
                            let pat = ParamPattern::Symbol(SymbolId(s));
                            let kw = self.intern_keyword_for_var(&pat, item)?;
                            (kw, pat)
                        } else if spec[0].is_cons() {
                            let kw_pair = self
                                .heap
                                .list_to_vec(spec[0])
                                .map_err(|m| self.make_error("PROGRAM-ERROR", &m, spec[0]))?;
                            if kw_pair.len() != 2 {
                                return Err(self.make_error(
                                    "PROGRAM-ERROR",
                                    "Invalid &KEY ((keyword var) ...) spec",
                                    item,
                                ));
                            }
                            let Some(kw_raw) = kw_pair[0].as_symbol_raw() else {
                                return Err(self.make_error(
                                    "PROGRAM-ERROR",
                                    "&KEY keyword name must be a symbol",
                                    kw_pair[0],
                                ));
                            };
                            let pat = self.parse_param_pattern(
                                kw_pair[1],
                                destructuring,
                                omitted_default,
                            )?;
                            (SymbolId(kw_raw), pat)
                        } else {
                            return Err(self.make_error(
                                "PROGRAM-ERROR",
                                "Invalid parameter spec",
                                item,
                            ));
                        };
                        let default = spec.get(1).copied().unwrap_or(omitted_default);
                        let supplied_p = spec
                            .get(2)
                            .and_then(|v| v.as_symbol_raw())
                            .filter(|_| !spec[2].is_nil())
                            .map(SymbolId);
                        keys.push(KeyParam {
                            keyword,
                            pattern,
                            default,
                            supplied_p,
                        });
                    } else {
                        return Err(self.make_error(
                            "PROGRAM-ERROR",
                            "Invalid &KEY parameter spec",
                            item,
                        ));
                    }
                }
                Mode::Aux => {
                    if let Some(s) = item.as_symbol_raw() {
                        aux.push((SymbolId(s), Value::NIL));
                    } else if item.is_cons() {
                        let spec = self
                            .heap
                            .list_to_vec(item)
                            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, item))?;
                        if spec.is_empty() || spec.len() > 2 {
                            return Err(self.make_error(
                                "PROGRAM-ERROR",
                                "Invalid &AUX parameter spec",
                                item,
                            ));
                        }
                        let Some(s) = spec[0].as_symbol_raw() else {
                            return Err(self.make_error(
                                "PROGRAM-ERROR",
                                "&AUX variable must be a symbol",
                                spec[0],
                            ));
                        };
                        let init = spec.get(1).copied().unwrap_or(Value::NIL);
                        aux.push((SymbolId(s), init));
                    } else {
                        return Err(self.make_error(
                            "PROGRAM-ERROR",
                            "Invalid &AUX parameter spec",
                            item,
                        ));
                    }
                }
            }
        }

        if !cur.is_nil() {
            if !destructuring {
                return Err(self.make_error(
                    "PROGRAM-ERROR",
                    "Ordinary lambda list cannot be dotted",
                    list,
                ));
            }
            if rest.is_some() {
                return Err(self.make_error(
                    "PROGRAM-ERROR",
                    "Cannot combine &REST/&BODY with dotted tail",
                    list,
                ));
            }
            let Some(tail_raw) = cur.as_symbol_raw() else {
                return Err(self.make_error(
                    "PROGRAM-ERROR",
                    "Dotted lambda list tail must be a symbol",
                    cur,
                ));
            };
            rest = Some(ParamPattern::Symbol(SymbolId(tail_raw)));
        }

        Ok(LambdaList {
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

    pub(crate) fn eval_defun(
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
        let lambda_tail = self.heap.cdr(tail).unwrap_or(Value::NIL);
        if let Some(base_sym) = self.parse_setf_fn_name(parts[0]) {
            let closure_val = self.make_closure(Some(base_sym), lambda_tail, env)?;
            self.setf_functions.insert(base_sym, closure_val);
            self.maybe_compile_closure_eager(closure_val);
            return Ok(parts[0]);
        }
        let Some(name_raw) = parts[0].as_symbol_raw() else {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                "DEFUN name must be a symbol or (SETF symbol)",
                form,
            ));
        };
        let name_sym = SymbolId(name_raw);
        if self.is_protected_intrinsic(name_sym) {
            return Ok(parts[0]);
        }
        self.invalidate_struct_fn(name_sym);
        let def_span = self.source_table.span_of(form);
        if let Some(sp) = def_span {
            self.xref.record_def_span(0, name_sym, sp);
        }
        let closure_val = self.make_closure(Some(name_sym), lambda_tail, env)?;
        if let Some((0, c_idx)) = closure_val.as_function() {
            if let Some(sp) = def_span {
                self.source_table.closure_spans.insert(c_idx, sp);
            }
            self.inline_source_closures.insert(name_sym, c_idx);
        }
        let entry = self.heap.symbols.get_mut(name_sym);
        entry.function = closure_val;
        entry.is_macro = false;
        self.maybe_compile_closure_eager(closure_val);
        if let Some((0, c_idx)) = closure_val.as_function()
            && self.closures[c_idx as usize].compiled_bc.is_none()
        {
            self.record_ast_xref(name_sym, c_idx as usize);
        }
        Ok(parts[0])
    }

    fn record_ast_xref(&mut self, fn_sym: SymbolId, c_idx: usize) {
        let body = self.closures[c_idx].body.clone();
        let mut info = DebugInfo {
            source_span: self.source_table.closure_spans.get(&(c_idx as u32)).copied(),
            ..Default::default()
        };
        let mut worklist: Vec<Value> = body.to_vec();
        let mut visited = std::collections::HashSet::new();
        while let Some(v) = worklist.pop() {
            if let Some(sr) = v.as_symbol_raw() {
                let s = SymbolId(sr);
                if self.heap.symbols.get(s).is_special {
                    info.special_reads.push(s);
                }
                continue;
            }
            let Some(cid) = v.as_cons() else {
                continue;
            };
            if !visited.insert(cid) {
                continue;
            }
            let car = self.heap.conses.car(cid);
            let cdr = self.heap.conses.cdr(cid);
            if let Some(h_raw) = car.as_symbol_raw() {
                let h = SymbolId(h_raw);
                let h_name = self.heap.symbols.name(h);
                if h_name == "QUOTE" {
                    continue;
                }
                if h_name == "SETQ" || h_name == "SETF" {
                    let mut cur = cdr;
                    while let Some(c1) = cur.as_cons() {
                        let target = self.heap.conses.car(c1);
                        if let Some(t_raw) = target.as_symbol_raw() {
                            let ts = SymbolId(t_raw);
                            if self.heap.symbols.get(ts).is_special {
                                info.special_writes.push(ts);
                            }
                        } else if target.is_cons() {
                            worklist.push(target);
                        }
                        let rest = self.heap.conses.cdr(c1);
                        if let Some(c2) = rest.as_cons() {
                            worklist.push(self.heap.conses.car(c2));
                            cur = self.heap.conses.cdr(c2);
                        } else {
                            break;
                        }
                    }
                    continue;
                }
                if self.heap.symbols.get(h).is_macro {
                    info.macro_uses.push(h);
                } else {
                    info.calls.push(h);
                }
                if h_name == "FUNCTION"
                    && let Some(c1) = cdr.as_cons()
                    && let Some(f_raw) = self.heap.conses.car(c1).as_symbol_raw()
                {
                    info.calls.push(SymbolId(f_raw));
                }
            } else {
                worklist.push(car);
            }
            let mut cur = cdr;
            while let Some(c1) = cur.as_cons() {
                worklist.push(self.heap.conses.car(c1));
                cur = self.heap.conses.cdr(c1);
            }
        }
        self.xref.record_function_debug(fn_sym, &info);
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
        if let Some(sp) = self.source_table.span_of(form) {
            self.xref.record_def_span(0, name_sym, sp);
        }
        self.invalidate_struct_fn(name_sym);
        let lambda_tail = self.heap.cdr(tail).unwrap_or(Value::NIL);
        let closure_val = self.make_macro_closure(Some(name_sym), lambda_tail, env)?;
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
        if let Some(sp) = self.source_table.span_of(form) {
            self.xref.record_def_span(1, sym, sp);
        }
        self.heap.symbols.get_mut(sym).is_special = true;
        if parts.len() >= 2 && (always_assign || self.heap.symbols.get(sym).value == Value::UNBOUND)
        {
            let val = self.eval(parts[1], env)?;
            let old_val = self.heap.symbols.get(sym).value;
            self.heap.symbols.get_mut(sym).value = val;
            if (self.debug_flags & DEBUG_FLAG_RECORD) != 0 {
                let name = self.symbol_display_name(sym);
                self.record_var_write(name, old_val, val)?;
            }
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
            let cval = self.make_macro_closure(Some(sym), lambda_tail, env)?;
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
        let saved_go_len = self.active_go_tags.len();
        for &k in tag_positions.keys() {
            self.active_go_tags.push(k);
        }
        let mut pc = 0;
        let res = loop {
            if pc >= items.len() {
                break Ok(Value::NIL);
            }
            let item = items[pc];
            if item.is_cons() {
                match self.eval(item, env) {
                    Ok(_) => pc += 1,
                    Err(ControlSignal::Go { tag }) => {
                        if let Some(&target_pc) = tag_positions.get(&tag) {
                            pc = target_pc + 1;
                        } else {
                            break Err(ControlSignal::Go { tag });
                        }
                    }
                    Err(other) => break Err(other),
                }
            } else {
                pc += 1;
            }
        };
        self.active_go_tags.truncate(saved_go_len);
        res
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
        self.active_catch_tags.push(catch_tag);
        let res = match self.eval_body(&args[1..], env) {
            Ok(v) => Ok(v),
            Err(ControlSignal::Throw { tag, value }) if tag == catch_tag => Ok(value),
            Err(other) => Err(other),
        };
        self.active_catch_tags.pop();
        res
    }

    #[inline(never)]
    fn eval_go(&mut self, tail: Value, form: Value) -> Result<Value, ControlSignal> {
        let args = self
            .heap
            .list_to_vec(tail)
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
        if args.len() != 1 {
            return Err(self.make_error("PROGRAM-ERROR", "GO requires 1 tag", form));
        }
        if !self.active_go_tags.contains(&args[0]) {
            return Err(self.make_error(
                "CONTROL-ERROR",
                "Attempt to GO to a nonexistent tag",
                args[0],
            ));
        }
        Err(ControlSignal::Go { tag: args[0] })
    }

    #[inline(never)]
    fn eval_throw(
        &mut self,
        tail: Value,
        env: &mut LexicalEnv,
        form: Value,
    ) -> Result<Value, ControlSignal> {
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
        if !self.active_catch_tags.contains(&tag) {
            return Err(self.make_error(
                "CONTROL-ERROR",
                "Attempt to THROW to a nonexistent catch tag",
                tag,
            ));
        }
        Err(ControlSignal::Throw { tag, value })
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
        if matches!(
            protected_res,
            Err(ControlSignal::TimeTravelPause | ControlSignal::DebugAbort { .. })
        ) {
            return protected_res;
        }
        let saved_mv = self.multiple_values.clone();
        let saved_unwinding = self.debug_unwinding;
        self.debug_unwinding = false;
        // Always run cleanup forms even if `protected_res` triggered `return-from`, `go`, `throw`, or `error`!
        let _ = self.eval_body(&args[1..], env)?;
        self.debug_unwinding = saved_unwinding;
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

        let body_specials = self.collect_declared_specials(&args[2..]);
        let saved_vars_len = env.vars.len();
        let saved_specials_len = env.local_specials.len();
        let mut dynamic_restores = Vec::new();
        for (i, v_sym) in var_list.iter().enumerate() {
            if let Some(s) = v_sym.as_symbol_raw() {
                let bound_val = vals.get(i).copied().unwrap_or(Value::NIL);
                self.bind_var_respecting_special(
                    SymbolId(s),
                    bound_val,
                    &body_specials,
                    env,
                    &mut dynamic_restores,
                );
            }
        }
        let res = self.eval_body(&args[2..], env);
        env.vars.truncate(saved_vars_len);
        env.local_specials.truncate(saved_specials_len);
        self.restore_dynamic_vars(dynamic_restores);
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

    fn condition_value_for_report(&mut self, rep: &ConditionReport) -> Value {
        if rep.instance != Value::UNBOUND {
            return rep.instance;
        }
        let cond_sym = self
            .heap
            .symbols
            .intern_in(self.heap.symbols.cl_pkg, &rep.condition_type);
        if let Some(&cid) = self.class_by_name.get(&cond_sym) {
            let mut slot_vals: Vec<Value> = self.classes[cid.0 as usize]
                .slots
                .iter()
                .map(|(_, _, def_val)| *def_val)
                .collect();
            let datum = if rep.datum_raw == Value::UNBOUND.0 {
                Value::NIL
            } else {
                Value(rep.datum_raw)
            };
            let cell_name = if rep.condition_type == "UNDEFINED-FUNCTION" && datum.is_cons() {
                datum
                    .as_cons()
                    .map_or(datum, |cid| self.heap.conses.car(cid))
            } else {
                datum
            };
            let msg_val = self.heap.alloc_str(&rep.message);
            let cl_pkg = self.heap.symbols.cl_pkg;
            for (i, (slot_sym, _, _)) in self.classes[cid.0 as usize].slots.iter().enumerate() {
                let sname = self.heap.symbols.name(*slot_sym);
                match sname {
                    "DATUM" | "PATHNAME" | "PACKAGE" | "STREAM" | "OBJECT" | "INSTANCE" => {
                        slot_vals[i] = datum;
                    }
                    "NAME" => slot_vals[i] = cell_name,
                    "EXPECTED-TYPE" => slot_vals[i] = Value::NIL,
                    "FORMAT-CONTROL" => slot_vals[i] = msg_val,
                    _ => {}
                }
            }
            let _ = cl_pkg;
            return self.heap.alloc_instance(cid, slot_vals);
        }
        self.heap.alloc_str(&rep.message)
    }

    fn condition_matches_type(
        &mut self,
        rep: &ConditionReport,
        type_spec: Value,
    ) -> Result<bool, ControlSignal> {
        if let Some(sym_raw) = type_spec.as_symbol_raw() {
            let sym = SymbolId(sym_raw);
            let name = self.heap.symbols.name(sym);
            if name == "T" || name == "CONDITION" {
                return Ok(true);
            }
            if name == rep.condition_type {
                return Ok(true);
            }
            if rep.instance != Value::UNBOUND
                && let Some((cid, _)) = rep.instance.as_instance()
                && let Some(target_cid) = self.class_by_name.get(&sym)
                && self.classes[cid.0 as usize].cpl.contains(target_cid)
            {
                return Ok(true);
            }
            let cond_sym = self
                .heap
                .symbols
                .intern_in(self.heap.symbols.cl_pkg, &rep.condition_type);
            if let Some(&cond_cid) = self.class_by_name.get(&cond_sym)
                && let Some(target_cid) = self.class_by_name.get(&sym)
            {
                return Ok(self.classes[cond_cid.0 as usize].cpl.contains(target_cid));
            }
            return Ok(false);
        }
        if let Ok(parts) = self.heap.list_to_vec(type_spec)
            && let Some(head_sym) = parts.first().and_then(|v| v.as_symbol_raw())
        {
            match self.heap.symbols.name(SymbolId(head_sym)) {
                "OR" => {
                    for &sub in &parts[1..] {
                        if self.condition_matches_type(rep, sub)? {
                            return Ok(true);
                        }
                    }
                    return Ok(false);
                }
                "AND" => {
                    for &sub in &parts[1..] {
                        if !self.condition_matches_type(rep, sub)? {
                            return Ok(false);
                        }
                    }
                    return Ok(true);
                }
                "NOT" if parts.len() == 2 => {
                    return Ok(!self.condition_matches_type(rep, parts[1])?);
                }
                _ => {}
            }
        }
        Ok(false)
    }

    pub(crate) fn invoke_dynamic_handlers(
        &mut self,
        rep: &mut ConditionReport,
        start_floor: usize,
    ) -> Result<(), ControlSignal> {
        let cond_val = self.condition_value_for_report(rep);
        if rep.instance == Value::UNBOUND {
            rep.instance = cond_val;
        }
        if let Some(floor) = self.pending_restart_assoc.take() {
            for r in self.restart_stack.iter_mut().skip(floor) {
                r.associated_conditions.push(cond_val);
            }
        }
        if rep.handlers_invoked || self.handler_stack.len() <= start_floor {
            return Ok(());
        }
        if start_floor == 0 {
            rep.handlers_invoked = true;
        }
        let mut idx = self.handler_stack.len();
        while idx > start_floor {
            idx -= 1;
            let handler = self.handler_stack[idx].clone();
            if self.condition_matches_type(rep, handler.type_spec)? {
                if handler.is_handler_case {
                    // Inner HANDLER-CASE / IGNORE-ERRORS handles this condition directly;
                    // stop before searching any outer HANDLER-BIND handlers.
                    return Err(ControlSignal::Condition(rep.clone()));
                }
                // Temporarily hide this handler and any deeper frames while executing it so
                // re-signaling a condition from inside the handler propagates outward instead
                // of re-entering the same handler indefinitely.
                let hidden = self.handler_stack.split_off(idx);
                let mut tmp_env = LexicalEnv::new();
                let call_res = self.apply_function(handler.func, &[cond_val], &mut tmp_env);
                self.handler_stack.extend(hidden);
                let _ = call_res?;
            }
        }
        Ok(())
    }

    pub(crate) fn dispatch_condition_signal(
        &mut self,
        sig: ControlSignal,
    ) -> Result<ConditionReport, ControlSignal> {
        match sig {
            ControlSignal::Condition(mut rep) => {
                if !rep.handlers_invoked {
                    let bos_sym = self
                        .heap
                        .symbols
                        .find_in(self.heap.symbols.cl_pkg, "*BREAK-ON-SIGNALS*");
                    let bos_val = bos_sym.map_or(Value::NIL, |s| self.heap.symbols.get(s).value);
                    if !bos_val.is_nil()
                        && bos_val != Value::UNBOUND
                        && self.condition_matches_type(&rep, bos_val).unwrap_or(false)
                    {
                        if let Some(sym) = bos_sym {
                            self.heap.symbols.get_mut(sym).value = Value::NIL;
                        }
                        let brk_res = self.invoke_debugger(rep.clone(), true);
                        if let Some(sym) = bos_sym {
                            self.heap.symbols.get_mut(sym).value = bos_val;
                        }
                        brk_res?;
                    }
                }
                self.invoke_dynamic_handlers(&mut rep, 0)?;
                Ok(rep)
            }
            other => Err(other),
        }
    }

    pub(crate) fn dispatch_error_datum(
        &mut self,
        args: &[Value],
        form: Value,
    ) -> Result<(), ControlSignal> {
        self.debug_unwinding = false;
        match self.signal_condition_datum(args, form) {
            ControlSignal::Condition(rep) => {
                let _ = self.maybe_debug_condition(rep)?;
                Ok(())
            }
            other => Err(other),
        }
    }

    fn alloc_restart_value(&mut self, restart: &ActiveRestart) -> Value {
        let id_val = Value::from_fixnum(restart.id as i64);
        let name_val = restart
            .name
            .map_or(Value::NIL, |s| Value::from_symbol_raw(s.0));
        let report_val = self.heap.alloc_str(&restart.report);
        self.heap
            .alloc_instance(self.restart_class_id, vec![id_val, name_val, report_val])
    }

    fn restart_visible(&mut self, r: &ActiveRestart, cond: Option<Value>) -> bool {
        if let Some(c) = cond
            && !r.associated_conditions.is_empty()
            && !r
                .associated_conditions
                .iter()
                .any(|&ac| self.values_eql(ac, c))
        {
            return false;
        }
        let Some(test_fn) = r.test_fn else {
            return true;
        };
        let arg = cond.unwrap_or(Value::NIL);
        let mut tmp_env = LexicalEnv::new();
        self.apply_function(test_fn, &[arg], &mut tmp_env)
            .is_ok_and(|v| !v.is_nil())
    }

    fn find_active_restart(
        &mut self,
        designator: Value,
        cond: Option<Value>,
    ) -> Option<ActiveRestart> {
        if let Some((cid, idx)) = designator.as_instance()
            && cid == self.restart_class_id
        {
            let target_id = self
                .heap
                .instances
                .get(idx as usize)
                .and_then(|slots| slots.first())
                .and_then(|v| v.as_fixnum())? as u64;
            return self
                .restart_stack
                .iter()
                .rev()
                .find(|r| r.id == target_id)
                .cloned();
        }
        let target_sym = SymbolId(designator.as_symbol_raw()?);
        let target_name = self.heap.symbols.name(target_sym).to_string();
        let len = self.restart_stack.len();
        for i in (0..len).rev() {
            let cand = self.restart_stack[i].clone();
            let matches_name = cand
                .name
                .is_some_and(|s| self.heap.symbols.name(s) == target_name);
            if matches_name && self.restart_visible(&cand, cond) {
                return Some(cand);
            }
        }
        None
    }

    fn invoke_found_restart(
        &mut self,
        r: &ActiveRestart,
        args: &[Value],
    ) -> Result<Value, ControlSignal> {
        if r.unwinds {
            Err(ControlSignal::InvokeRestart {
                restart_id: r.id,
                args: args.to_vec(),
            })
        } else {
            let mut tmp_env = LexicalEnv::new();
            self.apply_function(r.func, args, &mut tmp_env)
        }
    }

    fn invoke_named_restart(
        &mut self,
        name: &str,
        invoke_args: &[Value],
        cond: Option<Value>,
        required: bool,
    ) -> Result<Value, ControlSignal> {
        let sym = self.heap.symbols.intern_in(self.heap.symbols.cl_pkg, name);
        let desig = Value::from_symbol_raw(sym.0);
        if let Some(r) = self.find_active_restart(desig, cond) {
            return self.invoke_found_restart(&r, invoke_args);
        }
        if required {
            Err(self.make_error(
                "CONTROL-ERROR",
                &format!("No active {name} restart"),
                Value::NIL,
            ))
        } else {
            Ok(Value::NIL)
        }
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
        let no_error_kw = Value::from_symbol_raw(
            self.heap
                .symbols
                .intern_in(self.heap.symbols.keyword_pkg, "NO-ERROR")
                .0,
        );
        let saved_hc = self.active_handler_case_types.len();
        let saved_hs = self.handler_stack.len();
        let mut no_error_clause: Option<Vec<Value>> = None;
        for &clause in &args[1..] {
            if let Ok(parts) = self.heap.list_to_vec(clause)
                && !parts.is_empty()
            {
                if parts[0] == no_error_kw {
                    no_error_clause = Some(parts);
                } else {
                    self.active_handler_case_types.push(parts[0]);
                    self.handler_stack.push(ActiveHandler {
                        type_spec: parts[0],
                        func: Value::NIL,
                        is_handler_case: true,
                    });
                }
            }
        }
        let try_res = self.eval(args[0], env);
        self.active_handler_case_types.truncate(saved_hc);
        self.handler_stack.truncate(saved_hs);
        match try_res {
            Ok(v) => {
                if let Some(ne_parts) = no_error_clause {
                    if ne_parts.len() < 2 {
                        return Ok(Value::NIL);
                    }
                    let vals = if self.multiple_values.is_empty() {
                        vec![v]
                    } else {
                        std::mem::take(&mut self.multiple_values)
                    };
                    let lambda_sym = self.heap.symbols.intern_cl("LAMBDA");
                    let mut lambda_items = Vec::with_capacity(ne_parts.len());
                    lambda_items.push(lambda_sym);
                    lambda_items.extend_from_slice(&ne_parts[1..]);
                    let lambda_form = self.heap.list(&lambda_items);
                    let closure = self.eval(lambda_form, env)?;
                    self.apply_function(closure, &vals, env)
                } else {
                    Ok(v)
                }
            }
            Err(ControlSignal::Condition(rep)) => {
                self.debug_unwinding = false;
                for &clause in &args[1..] {
                    let parts = self
                        .heap
                        .list_to_vec(clause)
                        .map_err(|m| self.make_error("PROGRAM-ERROR", &m, clause))?;
                    if parts.len() < 2 || parts[0] == no_error_kw {
                        continue;
                    }
                    if self.condition_matches_type(&rep, parts[0])? {
                        let mut handler_env = env.clone();
                        let var_list = self.heap.list_to_vec(parts[1]).unwrap_or_default();
                        if let Some(first_var) = var_list.first()
                            && let Some(vs) = first_var.as_symbol_raw()
                        {
                            let bound_val = self.condition_value_for_report(&rep);
                            handler_env.bind_var(SymbolId(vs), bound_val);
                        }
                        return self.eval_body(&parts[2..], &mut handler_env);
                    }
                }
                Err(ControlSignal::Condition(rep))
            }
            Err(other) => Err(other),
        }
    }

    fn eval_handler_bind(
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
                "HANDLER-BIND requires binding list",
                form,
            ));
        }
        let bindings = self
            .heap
            .list_to_vec(args[0])
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, args[0]))?;
        let saved_len = self.handler_stack.len();
        let mut evaluated_clauses = Vec::with_capacity(bindings.len());
        for binding in bindings {
            let parts = self
                .heap
                .list_to_vec(binding)
                .map_err(|m| self.make_error("PROGRAM-ERROR", &m, binding))?;
            if parts.len() != 2 {
                return Err(self.make_error(
                    "PROGRAM-ERROR",
                    "HANDLER-BIND clause must be (type handler-form)",
                    binding,
                ));
            }
            let fn_val = self.eval(parts[1], env)?;
            evaluated_clauses.push(ActiveHandler {
                type_spec: parts[0],
                func: fn_val,
                is_handler_case: false,
            });
        }
        // Push in reverse order so `.rev()` searches clauses left-to-right within one `handler-bind`.
        for h in evaluated_clauses.into_iter().rev() {
            self.handler_stack.push(h);
        }
        let res = self.eval_body(&args[1..], env);
        let my_handlers = self.handler_stack.split_off(saved_len);
        match res {
            Err(ControlSignal::Condition(rep)) if !rep.handlers_invoked => {
                let cond_val = self.condition_value_for_report(&rep);
                for handler in my_handlers.iter().rev() {
                    if self.condition_matches_type(&rep, handler.type_spec)? {
                        let mut tmp_env = LexicalEnv::new();
                        let _ = self.apply_function(handler.func, &[cond_val], &mut tmp_env)?;
                    }
                }
                Err(ControlSignal::Condition(rep))
            }
            other => other,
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
        let saved_active_len = self.active_restarts.len();
        let saved_stack_len = self.restart_stack.len();
        let mut handlers: Vec<(u64, Value)> = Vec::new();
        for &clause in &args[1..] {
            if let Ok(parts) = self.heap.list_to_vec(clause)
                && parts.len() >= 2
            {
                let sym_opt = parts[0].as_symbol_raw().map(SymbolId).filter(|s| s.0 != 0);
                let rname = sym_opt.map_or_else(
                    || "NIL".to_string(),
                    |s| self.heap.symbols.name(s).to_string(),
                );
                let lambda_list = parts[1];
                let mut body_idx = 2_usize;
                let mut report_desc = format!("Invoke restart {rname}");
                let mut test_fn: Option<Value> = None;
                while body_idx + 1 < parts.len() {
                    let Some(k_raw) = parts[body_idx].as_symbol_raw() else {
                        break;
                    };
                    if !self.heap.symbols.is_keyword(SymbolId(k_raw)) {
                        break;
                    }
                    let kname = self.heap.symbols.name(SymbolId(k_raw));
                    let kval = parts[body_idx + 1];
                    match kname {
                        "REPORT" => {
                            if let Some(s) = self.heap.get_str(kval) {
                                report_desc = s;
                            }
                            body_idx += 2;
                        }
                        "TEST" => {
                            if let Ok(fn_v) = self.eval(kval, env) {
                                test_fn = Some(fn_v);
                            }
                            body_idx += 2;
                        }
                        "INTERACTIVE" => {
                            body_idx += 2;
                        }
                        _ => break,
                    }
                }
                let body_list = self.heap.list(&parts[body_idx..]);
                let fn_spec = self.heap.cons(lambda_list, body_list);
                let closure_val = self.make_closure(None, fn_spec, env)?;
                let id = self.next_restart_id;
                self.next_restart_id += 1;
                handlers.push((id, closure_val));
                self.active_restarts.push(RestartOption {
                    name: rname,
                    description: report_desc.clone(),
                });
                self.restart_stack.push(ActiveRestart {
                    id,
                    name: sym_opt,
                    report: report_desc,
                    unwinds: true,
                    func: closure_val,
                    test_fn,
                    associated_conditions: Vec::new(),
                });
            }
        }
        let assoc_floor = if self.restart_case_signals_directly(args[0], env) {
            Some(saved_stack_len)
        } else {
            None
        };
        let prev_pending = self.pending_restart_assoc;
        self.pending_restart_assoc = assoc_floor;
        let mut res = self.eval(args[0], env);
        self.pending_restart_assoc = prev_pending;
        if matches!(
            res,
            Err(ControlSignal::Condition(ref rep)) if !rep.handlers_invoked
        ) && let Err(ControlSignal::Condition(mut rep)) = res
        {
            res = match self.invoke_dynamic_handlers(&mut rep, 0) {
                Ok(()) => Err(ControlSignal::Condition(rep)),
                Err(sig) => Err(sig),
            };
        }
        self.active_restarts.truncate(saved_active_len);
        self.restart_stack.truncate(saved_stack_len);
        match res {
            Err(ControlSignal::InvokeRestart {
                restart_id,
                args: rargs,
            }) => {
                if let Some(&(_, fn_val)) = handlers.iter().find(|&&(id, _)| id == restart_id) {
                    let mut tmp_env = LexicalEnv::new();
                    return self.apply_function(fn_val, &rargs, &mut tmp_env);
                }
                Err(ControlSignal::InvokeRestart {
                    restart_id,
                    args: rargs,
                })
            }
            other => other,
        }
    }

    fn restart_case_signals_directly(&mut self, mut expr: Value, env: &mut LexicalEnv) -> bool {
        for _ in 0..16 {
            let Ok((expanded, did)) = self.macroexpand_1_step(expr, env) else {
                break;
            };
            expr = expanded;
            if !did {
                break;
            }
        }
        let Some(cid) = expr.as_cons() else {
            return false;
        };
        let Some(sr) = self.heap.conses.car(cid).as_symbol_raw() else {
            return false;
        };
        let sym = SymbolId(sr);
        self.heap.symbols.get(sym).package == self.heap.symbols.cl_pkg
            && matches!(
                self.heap.symbols.name(sym),
                "SIGNAL" | "ERROR" | "CERROR" | "WARN"
            )
    }

    fn eval_restart_bind(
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
                "RESTART-BIND requires bindings list",
                form,
            ));
        }
        let bindings = self
            .heap
            .list_to_vec(args[0])
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, args[0]))?;
        let saved_active_len = self.active_restarts.len();
        let saved_stack_len = self.restart_stack.len();
        for binding in bindings {
            let parts = self
                .heap
                .list_to_vec(binding)
                .map_err(|m| self.make_error("PROGRAM-ERROR", &m, binding))?;
            if parts.len() < 2 {
                self.active_restarts.truncate(saved_active_len);
                self.restart_stack.truncate(saved_stack_len);
                return Err(self.make_error(
                    "PROGRAM-ERROR",
                    "RESTART-BIND clause requires (name fn)",
                    binding,
                ));
            }
            let sym_opt = parts[0].as_symbol_raw().map(SymbolId).filter(|s| s.0 != 0);
            let rname = sym_opt.map_or_else(
                || "NIL".to_string(),
                |s| self.heap.symbols.name(s).to_string(),
            );
            let func = match self.eval(parts[1], env) {
                Ok(v) => v,
                Err(e) => {
                    self.active_restarts.truncate(saved_active_len);
                    self.restart_stack.truncate(saved_stack_len);
                    return Err(e);
                }
            };
            let mut test_fn: Option<Value> = None;
            let mut idx = 2_usize;
            while idx + 1 < parts.len() {
                if let Some(kr) = parts[idx].as_symbol_raw()
                    && self.heap.symbols.name(SymbolId(kr)) == "TEST-FUNCTION"
                {
                    test_fn = self.eval(parts[idx + 1], env).ok();
                }
                idx += 2;
            }
            let id = self.next_restart_id;
            self.next_restart_id += 1;
            let desc = format!("Invoke restart {rname}");
            self.active_restarts.push(RestartOption {
                name: rname,
                description: desc.clone(),
            });
            self.restart_stack.push(ActiveRestart {
                id,
                name: sym_opt,
                report: desc,
                unwinds: false,
                func,
                test_fn,
                associated_conditions: Vec::new(),
            });
        }
        let res = self.eval_body(&args[1..], env);
        self.active_restarts.truncate(saved_active_len);
        self.restart_stack.truncate(saved_stack_len);
        res
    }

    fn eval_with_simple_restart(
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
                "WITH-SIMPLE-RESTART requires (name fmt-ctrl &rest args)",
                form,
            ));
        }
        let spec = self
            .heap
            .list_to_vec(args[0])
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, args[0]))?;
        if spec.is_empty() {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                "WITH-SIMPLE-RESTART spec cannot be empty",
                args[0],
            ));
        }
        let sym_opt = spec[0].as_symbol_raw().map(SymbolId).filter(|s| s.0 != 0);
        let rname = sym_opt.map_or_else(
            || "NIL".to_string(),
            |s| self.heap.symbols.name(s).to_string(),
        );
        let mut fmt_args = Vec::new();
        for &a in spec.get(2..).unwrap_or(&[]) {
            fmt_args.push(self.eval(a, env)?);
        }
        let report_desc = if let Some(&ctrl_form) = spec.get(1) {
            let ctrl_val = self.eval(ctrl_form, env)?;
            if let Some(ctrl_str) = self.heap.get_str(ctrl_val) {
                self.format_control(&ctrl_str, &fmt_args)?.0
            } else {
                format!("Simple restart {rname}")
            }
        } else {
            format!("Simple restart {rname}")
        };
        let id = self.next_restart_id;
        self.next_restart_id += 1;
        let saved_active_len = self.active_restarts.len();
        let saved_stack_len = self.restart_stack.len();
        self.active_restarts.push(RestartOption {
            name: rname,
            description: report_desc.clone(),
        });
        self.restart_stack.push(ActiveRestart {
            id,
            name: sym_opt,
            report: report_desc,
            unwinds: true,
            func: Value::NIL,
            test_fn: None,
            associated_conditions: Vec::new(),
        });
        let res = self.eval_body(&args[1..], env);
        self.active_restarts.truncate(saved_active_len);
        self.restart_stack.truncate(saved_stack_len);
        match res {
            Err(ControlSignal::InvokeRestart { restart_id, .. }) if restart_id == id => {
                self.multiple_values = vec![Value::NIL, Value::T];
                Ok(Value::NIL)
            }
            other => other,
        }
    }

    fn eval_loop(
        &mut self,
        tail: Value,
        env: &mut LexicalEnv,
        form: Value,
    ) -> Result<Value, ControlSignal> {
        let expanded = loop_expander::LoopExpander::expand(self, tail, form)?;
        self.eval(expanded, env)
    }

    #[inline]
    fn invalidate_struct_fn(&mut self, sym: SymbolId) {
        self.struct_accessors.remove(&sym);
        self.struct_predicates.remove(&sym);
    }

    pub(crate) fn nreverse_value(&mut self, seq: Value) -> Result<Value, ControlSignal> {
        if seq.is_nil() {
            return Ok(Value::NIL);
        }
        if seq.is_cons() {
            let mut prev = Value::NIL;
            let mut cur = seq;
            while let Some(cid) = cur.as_cons() {
                let next = self.heap.conses.cdr(cid);
                self.heap.conses.set_cdr(cid, prev);
                prev = cur;
                cur = next;
            }
            if !cur.is_nil() {
                let mut tail = cur;
                while let Some(cid) = prev.as_cons() {
                    let back = self.heap.conses.cdr(cid);
                    self.heap.conses.set_cdr(cid, tail);
                    tail = prev;
                    prev = back;
                }
                return Err(self.make_error("TYPE-ERROR", "Expected proper list", seq));
            }
            return Ok(prev);
        }
        if seq.as_short_str_bytes().is_some()
            && let Some(rev) = self
                .heap
                .with_str(seq, |s| s.chars().rev().collect::<String>())
        {
            return Ok(self.heap.alloc_owned_str(rev));
        }
        if let Some(v) = self.heap.reverse_vector_in_place(seq) {
            return Ok(v);
        }
        Err(self.make_error("TYPE-ERROR", "Expected SEQUENCE", seq))
    }

    pub(crate) fn reverse_value(&mut self, seq: Value) -> Result<Value, ControlSignal> {
        if seq.is_nil() {
            return Ok(Value::NIL);
        }
        if seq.is_cons() {
            let mut cur = seq;
            let mut acc = Value::NIL;
            while let Some(cid) = cur.as_cons() {
                let car = self.heap.conses.car(cid);
                cur = self.heap.conses.cdr(cid);
                acc = self.heap.cons(car, acc);
            }
            if !cur.is_nil() {
                return Err(self.make_error("TYPE-ERROR", "Expected proper list", seq));
            }
            return Ok(acc);
        }
        if let Some(rev) = self
            .heap
            .with_str(seq, |s| s.chars().rev().collect::<String>())
        {
            return Ok(self.heap.alloc_str(&rev));
        }
        let mut items = self.sequence_elements(seq)?;
        items.reverse();
        Ok(self.heap.alloc_vector(items))
    }

    pub(crate) fn copy_list_value(&mut self, mut cur: Value) -> Value {
        let Some(first_cid) = cur.as_cons() else {
            return cur;
        };
        let head = self.heap.cons(self.heap.conses.car(first_cid), Value::NIL);
        let mut tail_cid = head.as_cons().expect("fresh cons");
        cur = self.heap.conses.cdr(first_cid);
        while let Some(cid) = cur.as_cons() {
            let next_car = self.heap.conses.car(cid);
            let next_cdr = self.heap.conses.cdr(cid);
            let cell = self.heap.cons(next_car, Value::NIL);
            self.heap.conses.set_cdr(tail_cid, cell);
            tail_cid = cell.as_cons().expect("fresh cons");
            cur = next_cdr;
        }
        if !cur.is_nil() {
            self.heap.conses.set_cdr(tail_cid, cur);
        }
        head
    }

    pub(crate) fn subseq_value(
        &mut self,
        seq: Value,
        start_val: Value,
        end_val: Option<Value>,
    ) -> Result<Value, ControlSignal> {
        let start = start_val.as_fixnum().unwrap_or(0).max(0) as usize;
        let end_opt = end_val
            .and_then(Value::as_fixnum)
            .map(|n| n.max(0) as usize);
        if let Some(sub) = self.heap.alloc_subseq_str(seq, start, end_opt) {
            Ok(sub)
        } else if seq.is_list() {
            let items = self
                .heap
                .list_to_vec(seq)
                .map_err(|m| self.make_error("TYPE-ERROR", &m, seq))?;
            let end = end_opt.unwrap_or(items.len()).min(items.len()).max(start);
            Ok(self.heap.list(&items[start.min(items.len())..end]))
        } else {
            let items = self.sequence_elements(seq)?;
            let end = end_opt.unwrap_or(items.len()).min(items.len()).max(start);
            Ok(self
                .heap
                .alloc_vector(items[start.min(items.len())..end].to_vec()))
        }
    }

    pub(crate) fn fast_gethash(
        &mut self,
        key: Value,
        ht: Value,
        default_val: Value,
    ) -> Result<Value, ControlSignal> {
        let Some(ht_id) = self.heap.hash_table_id(ht) else {
            return Err(self.make_error("TYPE-ERROR", "Expected HASH-TABLE", ht));
        };
        if let Some(val) = self.heap.hash_table_get(ht_id, key) {
            self.multiple_values.clear();
            self.multiple_values.push(val);
            self.multiple_values.push(Value::T);
            Ok(val)
        } else {
            self.multiple_values.clear();
            self.multiple_values.push(default_val);
            self.multiple_values.push(Value::NIL);
            Ok(default_val)
        }
    }

    pub(crate) fn fast_vector_push_extend(
        &mut self,
        elt: Value,
        arr: Value,
        ext_val: Option<Value>,
    ) -> Result<Value, ControlSignal> {
        let ext = ext_val
            .and_then(rucl_core::Value::as_fixnum)
            .map_or(1usize, |n| n.max(1) as usize);
        match self.heap.vector_push(elt, arr, Some(ext)) {
            Ok(Some(idx)) => Ok(Value::from_fixnum(idx as i64)),
            Ok(None) => Ok(Value::NIL),
            Err(m) => Err(self.make_error("TYPE-ERROR", &m, arr)),
        }
    }

    fn register_struct_closure(
        &mut self,
        fn_sym: SymbolId,
        params: LambdaList,
        body_form: Value,
        env: &LexicalEnv,
    ) {
        let idx = self.closures.len() as u32;
        self.closures.push(Closure {
            name: Some(fn_sym),
            params: Rc::new(params),
            body: Rc::new(vec![body_form]),
            env: env.clone(),
            docstring: None,
            call_count: 0,
            compiled_bc: None,
            upval_cells: Vec::new(),
        });
        let fn_val = Value::from_function(0, idx);
        self.heap.symbols.get_mut(fn_sym).function = fn_val;
        self.maybe_compile_closure_eager(fn_val);
    }

    fn parse_defstruct_slot_spec(
        &self,
        spec: Value,
        form: Value,
    ) -> Result<(SymbolId, Value, bool), ControlSignal> {
        if let Some(s_raw) = spec.as_symbol_raw() {
            return Ok((SymbolId(s_raw), Value::NIL, false));
        }
        let s_parts = self
            .heap
            .list_to_vec(spec)
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
        let Some(s_raw) = s_parts.first().and_then(|v| v.as_symbol_raw()) else {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                "DEFSTRUCT slot name must be a symbol",
                spec,
            ));
        };
        let initform = s_parts.get(1).copied().unwrap_or(Value::NIL);
        let mut read_only = false;
        if s_parts.len() > 2 {
            for pair in s_parts[2..].as_chunks::<2>().0 {
                if let Some(k_raw) = pair[0].as_symbol_raw()
                    && self.heap.symbols.name(SymbolId(k_raw)) == "READ-ONLY"
                {
                    read_only = !pair[1].is_nil();
                }
            }
        }
        Ok((SymbolId(s_raw), initform, read_only))
    }

    fn collect_lambda_bound_syms(ll: &LambdaList, out: &mut Vec<SymbolId>) {
        fn push_pat(pat: &ParamPattern, out: &mut Vec<SymbolId>) {
            match pat {
                ParamPattern::Symbol(s) => out.push(*s),
                ParamPattern::Destructure(sub) => Vm::collect_lambda_bound_syms(sub, out),
            }
        }
        if let Some(w) = ll.whole {
            out.push(w);
        }
        if let Some(e) = ll.environment {
            out.push(e);
        }
        for p in &ll.required {
            push_pat(p, out);
        }
        for o in &ll.optional {
            push_pat(&o.pattern, out);
            if let Some(sp) = o.supplied_p {
                out.push(sp);
            }
        }
        if let Some(r) = &ll.rest {
            push_pat(r, out);
        }
        for k in &ll.keys {
            push_pat(&k.pattern, out);
            if let Some(sp) = k.supplied_p {
                out.push(sp);
            }
        }
        for (a, _) in &ll.aux {
            out.push(*a);
        }
    }

    fn fill_boa_omitted_defaults(
        &self,
        boa_raw: Value,
        ll: &mut LambdaList,
        slots: &[(SymbolId, Value, bool)],
    ) {
        let Ok(items) = self.heap.list_to_vec(boa_raw) else {
            return;
        };
        let slot_default_for = |sym: SymbolId| -> Option<Value> {
            let name = self.heap.symbols.name(sym);
            slots
                .iter()
                .find(|(s, _, _)| *s == sym || self.heap.symbols.name(*s) == name)
                .map(|(_, init, _)| *init)
        };
        #[derive(Copy, Clone, PartialEq, Eq)]
        enum Sec {
            Other,
            Opt,
            Key,
        }
        let mut sec = Sec::Other;
        let mut opt_idx = 0usize;
        let mut key_idx = 0usize;
        for item in items {
            if let Some(s) = item.as_symbol_raw() {
                match self.heap.symbols.name(SymbolId(s)) {
                    "&OPTIONAL" => {
                        sec = Sec::Opt;
                        continue;
                    }
                    "&KEY" => {
                        sec = Sec::Key;
                        continue;
                    }
                    "&REST" | "&BODY" | "&AUX" => {
                        sec = Sec::Other;
                        continue;
                    }
                    "&ALLOW-OTHER-KEYS" => continue,
                    _ => {}
                }
            }
            let has_explicit_default = item
                .as_cons()
                .and_then(|cid| self.heap.list_to_vec(Value::from_cons(cid)).ok())
                .is_some_and(|v| v.len() >= 2);
            match sec {
                Sec::Opt => {
                    if !has_explicit_default
                        && let Some(opt) = ll.optional.get_mut(opt_idx)
                        && let ParamPattern::Symbol(sym) = opt.pattern
                        && let Some(slot_def) = slot_default_for(sym)
                    {
                        opt.default = slot_def;
                    }
                    opt_idx += 1;
                }
                Sec::Key => {
                    if !has_explicit_default
                        && let Some(kp) = ll.keys.get_mut(key_idx)
                        && let ParamPattern::Symbol(sym) = kp.pattern
                        && let Some(slot_def) = slot_default_for(sym)
                    {
                        kp.default = slot_def;
                    }
                    key_idx += 1;
                }
                Sec::Other => {}
            }
        }
    }

    fn build_defstruct_constructor(
        &mut self,
        class_id: rucl_core::ClassId,
        slots: &[(SymbolId, Value, bool)],
        ctor_sym: SymbolId,
        boa_ll_opt: Option<Value>,
        env: &LexicalEnv,
    ) -> Result<(), ControlSignal> {
        let make_struct_sym = self.heap.symbols.intern_cl("RUCL-MAKE-STRUCT");
        let (ll, slot_arg_syms) = if let Some(boa_raw) = boa_ll_opt {
            let mut ll = self.parse_lambda_list(boa_raw, false)?;
            self.fill_boa_omitted_defaults(boa_raw, &mut ll, slots);
            let mut bound = Vec::new();
            Self::collect_lambda_bound_syms(&ll, &mut bound);
            let mut arg_syms = Vec::with_capacity(slots.len());
            for &(slot_sym, slot_init, _) in slots {
                let sname = self.heap.symbols.name(slot_sym);
                if let Some(&bs) = bound
                    .iter()
                    .find(|&&b| b == slot_sym || self.heap.symbols.name(b) == sname)
                {
                    arg_syms.push(Value::from_symbol_raw(bs.0));
                } else {
                    ll.aux.push((slot_sym, slot_init));
                    arg_syms.push(Value::from_symbol_raw(slot_sym.0));
                }
            }
            (ll, arg_syms)
        } else {
            let mut keys = Vec::with_capacity(slots.len());
            let mut arg_syms = Vec::with_capacity(slots.len());
            for &(slot_sym, slot_init, _) in slots {
                let sname = self.heap.symbols.name(slot_sym).to_string();
                let kw = self
                    .heap
                    .symbols
                    .intern_in(self.heap.symbols.keyword_pkg, &sname);
                keys.push(KeyParam {
                    keyword: kw,
                    pattern: ParamPattern::Symbol(slot_sym),
                    default: slot_init,
                    supplied_p: None,
                });
                arg_syms.push(Value::from_symbol_raw(slot_sym.0));
            }
            (
                LambdaList {
                    has_keys: !keys.is_empty(),
                    keys,
                    ..LambdaList::default()
                },
                arg_syms,
            )
        };
        let mut call_items = Vec::with_capacity(slot_arg_syms.len() + 2);
        call_items.push(make_struct_sym);
        call_items.push(Value::from_fixnum(class_id.0 as i64));
        call_items.extend(slot_arg_syms);
        let body_form = self.heap.list(&call_items);
        self.register_struct_closure(ctor_sym, ll, body_form, env);
        Ok(())
    }

    fn eval_defstruct(
        &mut self,
        tail: Value,
        env: &mut LexicalEnv,
        form: Value,
    ) -> Result<Value, ControlSignal> {
        let parts = self
            .heap
            .list_to_vec(tail)
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
        if parts.is_empty() {
            return Err(self.make_error("PROGRAM-ERROR", "DEFSTRUCT missing name", form));
        }

        // Parse name and options `(name opt1 opt2 ...)` or bare symbol `name`
        let (name_val, option_vals) = if let Some(s) = parts[0].as_symbol_raw() {
            (Value::from_symbol_raw(s), Vec::new())
        } else if parts[0].is_cons() {
            let head_parts = self
                .heap
                .list_to_vec(parts[0])
                .map_err(|m| self.make_error("PROGRAM-ERROR", &m, parts[0]))?;
            if head_parts.is_empty() || head_parts[0].as_symbol_raw().is_none() {
                return Err(self.make_error(
                    "PROGRAM-ERROR",
                    "DEFSTRUCT name must be a symbol",
                    parts[0],
                ));
            }
            (head_parts[0], head_parts[1..].to_vec())
        } else {
            return Err(self.make_error("PROGRAM-ERROR", "DEFSTRUCT invalid name spec", form));
        };

        let struct_sym = SymbolId(name_val.as_symbol_raw().unwrap());
        if let Some(sp) = self.source_table.span_of(form) {
            self.xref.record_def_span(2, struct_sym, sp);
        }
        let struct_name = self.heap.symbols.name(struct_sym).to_string();
        let class_id = rucl_core::ClassId(self.classes.len() as u32);

        let intern_sym_id = |vm: &mut Self, s: &str| -> SymbolId {
            let v = vm.heap.symbols.intern(s);
            SymbolId(v.as_symbol_raw().unwrap())
        };
        let default_ctor_sym = intern_sym_id(self, &format!("MAKE-{struct_name}"));
        let default_pred_sym = intern_sym_id(self, &format!("{struct_name}-P"));
        let default_copier_sym = intern_sym_id(self, &format!("COPY-{struct_name}"));

        let mut conc_name: Option<String> = Some(format!("{struct_name}-"));
        let mut constructors: Vec<(SymbolId, Option<Value>)> = Vec::new();
        let mut saw_constructor_opt = false;
        let mut predicate: Option<SymbolId> = Some(default_pred_sym);
        let mut copier: Option<SymbolId> = Some(default_copier_sym);
        let mut include_spec: Option<(SymbolId, Vec<Value>)> = None;

        for opt in option_vals {
            if let Some(s) = opt.as_symbol_raw() {
                match self.heap.symbols.name(SymbolId(s)) {
                    "CONC-NAME" => conc_name = None,
                    "CONSTRUCTOR" => {
                        saw_constructor_opt = true;
                        constructors.push((default_ctor_sym, None));
                    }
                    "PREDICATE" => predicate = Some(default_pred_sym),
                    "COPIER" => copier = Some(default_copier_sym),
                    _ => {}
                }
            } else if opt.is_cons() {
                let opt_parts = self
                    .heap
                    .list_to_vec(opt)
                    .map_err(|m| self.make_error("PROGRAM-ERROR", &m, opt))?;
                let Some(kw_raw) = opt_parts.first().and_then(|v| v.as_symbol_raw()) else {
                    continue;
                };
                match self.heap.symbols.name(SymbolId(kw_raw)) {
                    "CONC-NAME" => {
                        conc_name = match opt_parts.get(1).copied() {
                            None => None,
                            Some(v) if v.is_nil() => None,
                            Some(v) => Some(self.designator_str(v)),
                        };
                    }
                    "CONSTRUCTOR" => {
                        saw_constructor_opt = true;
                        match opt_parts.get(1).copied() {
                            None => constructors.push((default_ctor_sym, None)),
                            Some(v) if v.is_nil() => {}
                            Some(v) => {
                                let Some(c_raw) = v.as_symbol_raw() else {
                                    return Err(self.make_error(
                                        "PROGRAM-ERROR",
                                        "DEFSTRUCT :constructor name must be a symbol",
                                        v,
                                    ));
                                };
                                let boa = opt_parts.get(2).copied();
                                constructors.push((SymbolId(c_raw), boa));
                            }
                        }
                    }
                    "PREDICATE" => {
                        predicate = match opt_parts.get(1).copied() {
                            None => Some(default_pred_sym),
                            Some(v) if v.is_nil() => None,
                            Some(v) => v.as_symbol_raw().map(SymbolId),
                        };
                    }
                    "COPIER" => {
                        copier = match opt_parts.get(1).copied() {
                            None => Some(default_copier_sym),
                            Some(v) if v.is_nil() => None,
                            Some(v) => v.as_symbol_raw().map(SymbolId),
                        };
                    }
                    "INCLUDE" => {
                        if let Some(p_raw) = opt_parts.get(1).and_then(|v| v.as_symbol_raw()) {
                            include_spec = Some((SymbolId(p_raw), opt_parts[2..].to_vec()));
                        } else {
                            return Err(self.make_error(
                                "PROGRAM-ERROR",
                                "DEFSTRUCT :include requires parent structure symbol",
                                opt,
                            ));
                        }
                    }
                    _ => {}
                }
            }
        }
        if !saw_constructor_opt {
            constructors.push((default_ctor_sym, None));
        }

        // Assemble slots (inheriting parent slots first when `:include` is given)
        let mut cpl = vec![class_id];
        let mut parsed_slots: Vec<(SymbolId, Value, bool)> = Vec::new();
        if let Some((parent_sym, overrides)) = include_spec {
            let Some(&parent_cid) = self.class_by_name.get(&parent_sym) else {
                return Err(self.make_error(
                    "PROGRAM-ERROR",
                    "DEFSTRUCT :include parent structure not found",
                    Value::from_symbol_raw(parent_sym.0),
                ));
            };
            let parent_meta = self.classes[parent_cid.0 as usize].clone();
            for &anc in &parent_meta.cpl {
                if !cpl.contains(&anc) {
                    cpl.push(anc);
                }
            }
            for (idx, (ps, _, _)) in parent_meta.slots.iter().enumerate() {
                let initform = parent_meta
                    .struct_initforms
                    .get(idx)
                    .copied()
                    .unwrap_or(Value::NIL);
                let ro = parent_meta
                    .read_only_slots
                    .get(idx)
                    .copied()
                    .unwrap_or(false);
                parsed_slots.push((*ps, initform, ro));
            }
            for ov in overrides {
                let (ov_sym, ov_init, ov_ro) = self.parse_defstruct_slot_spec(ov, form)?;
                let ov_name = self.heap.symbols.name(ov_sym);
                if let Some(slot) = parsed_slots
                    .iter_mut()
                    .find(|(ps, _, _)| *ps == ov_sym || self.heap.symbols.name(*ps) == ov_name)
                {
                    slot.1 = ov_init;
                    slot.2 = slot.2 || ov_ro;
                }
            }
        }
        for root_name in ["STRUCTURE-OBJECT", "SLOT-OBJECT", "T"] {
            let r_val = self.heap.symbols.intern_cl(root_name);
            let r_sym = SymbolId(r_val.as_symbol_raw().unwrap());
            if let Some(&rcid) = self.class_by_name.get(&r_sym)
                && !cpl.contains(&rcid)
            {
                cpl.push(rcid);
            }
        }

        // Skip optional leading docstring before slot specifications
        let slot_start = if parts.len() > 1 && self.heap.get_str(parts[1]).is_some() {
            2
        } else {
            1
        };
        for &s_val in &parts[slot_start..] {
            let (s_sym, initform, read_only) = self.parse_defstruct_slot_spec(s_val, form)?;
            let sname = self.heap.symbols.name(s_sym);
            if let Some(existing) = parsed_slots
                .iter_mut()
                .find(|(es, _, _)| *es == s_sym || self.heap.symbols.name(*es) == sname)
            {
                existing.1 = initform;
                existing.2 = existing.2 || read_only;
            } else {
                parsed_slots.push((s_sym, initform, read_only));
            }
        }

        let mut class_slots = Vec::with_capacity(parsed_slots.len());
        let mut struct_initforms = Vec::with_capacity(parsed_slots.len());
        let mut read_only_slots = Vec::with_capacity(parsed_slots.len());
        for &(s_sym, initform, ro) in &parsed_slots {
            let sname = self.heap.symbols.name(s_sym).to_string();
            let kw = self
                .heap
                .symbols
                .intern_in(self.heap.symbols.keyword_pkg, &sname);
            class_slots.push((s_sym, Some(kw), Value::NIL));
            struct_initforms.push(initform);
            read_only_slots.push(ro);
        }

        let slot_initargs: Vec<Vec<SymbolId>> = class_slots
            .iter()
            .map(|(_, kw_opt, _)| kw_opt.iter().copied().collect())
            .collect();
        let n_struct_slots = class_slots.len();
        let existing_obj = self
            .class_by_name
            .get(&struct_sym)
            .and_then(|&cid| self.classes.get(cid.0 as usize))
            .map(|m| m.class_object)
            .filter(|v| !v.is_nil());
        self.classes.push(ClassMeta {
            id: class_id,
            name: struct_sym,
            class_object: existing_obj.unwrap_or(Value::NIL),
            cpl,
            slots: class_slots,
            slot_initargs,
            slot_class_owner: vec![None; n_struct_slots],
            class_slot_values: HashMap::new(),
            slot_initfuncs: vec![None; struct_initforms.len()],
            struct_initforms,
            read_only_slots,
            default_initargs: Vec::new(),
        });
        self.class_by_name.insert(struct_sym, class_id);
        if let Some(prev_obj) = existing_obj {
            if let Some((_, inst_idx)) = prev_obj.as_instance() {
                self.class_id_by_object.insert(inst_idx, class_id);
            }
        } else {
            let _ = self.init_class_object(class_id, "STRUCTURE-CLASS");
        }

        // 1. Constructors (keyword and/or BOA, possibly multiple or nil-suppressed)
        for (ctor_sym, boa_opt) in constructors {
            self.build_defstruct_constructor(class_id, &parsed_slots, ctor_sym, boa_opt, env)?;
        }

        let obj_sym_val = self.heap.symbols.intern("OBJ");
        let obj_sym = SymbolId(obj_sym_val.as_symbol_raw().unwrap());
        let single_obj_ll = LambdaList {
            required: vec![ParamPattern::Symbol(obj_sym)],
            ..LambdaList::default()
        };

        // 2. Predicate `<NAME>-P` or custom `:predicate` (or omitted when `:predicate nil`)
        if let Some(pred_sym) = predicate {
            self.struct_accessors.remove(&pred_sym);
            self.struct_predicates.insert(pred_sym, class_id.0);
            let class_eq_sym = self.heap.symbols.intern_cl("RUCL-INSTANCE-OF-P");
            let pred_body = self.heap.list(&[
                class_eq_sym,
                obj_sym_val,
                Value::from_fixnum(class_id.0 as i64),
            ]);
            self.register_struct_closure(pred_sym, single_obj_ll.clone(), pred_body, env);
        }

        // 3. Copier `COPY-<NAME>` or custom `:copier` (or omitted when `:copier nil`)
        if let Some(copier_sym) = copier {
            self.invalidate_struct_fn(copier_sym);
            let copy_fn_sym = self.heap.symbols.intern_cl("COPY-STRUCTURE");
            let copy_body = self.heap.list(&[copy_fn_sym, obj_sym_val]);
            self.register_struct_closure(copier_sym, single_obj_ll.clone(), copy_body, env);
        }

        // 4. Accessors `<CONC-NAME><SLOT>` (and SETF registration for mutable slots)
        let slot_ref_sym = self.heap.symbols.intern_cl("RUCL-SLOT-REF");
        for (slot_idx, &(slot_sym, _, read_only)) in parsed_slots.iter().enumerate() {
            let acc_sym = match &conc_name {
                None => slot_sym,
                Some(prefix) => {
                    let slot_name = self.heap.symbols.name(slot_sym).to_string();
                    let acc_name = format!("{prefix}{slot_name}");
                    intern_sym_id(self, &acc_name)
                }
            };
            self.accessor_slots.insert(acc_sym, slot_sym);
            self.struct_predicates.remove(&acc_sym);
            self.struct_accessors
                .insert(acc_sym, (class_id, slot_idx as u16, read_only));
            let acc_body = self.heap.list(&[
                slot_ref_sym,
                obj_sym_val,
                Value::from_fixnum(slot_idx as i64),
            ]);
            self.register_struct_closure(acc_sym, single_obj_ll.clone(), acc_body, env);
        }

        Ok(name_val)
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
        if let Some(sp) = self.source_table.span_of(form) {
            self.xref.record_def_span(2, class_sym, sp);
        }
        let class_id = rucl_core::ClassId(self.classes.len() as u32);

        // Compute topological Class Precedence List (CPL) and inherit parent slots!
        let mut super_syms = self
            .heap
            .list_to_vec(parts[1])
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, parts[1]))?;
        let is_define_condition = form
            .as_cons()
            .and_then(|cid| self.heap.conses.car(cid).as_symbol_raw())
            .is_some_and(|sr| self.heap.symbols.name(SymbolId(sr)) == "DEFINE-CONDITION");
        if is_define_condition && super_syms.is_empty() {
            super_syms.push(self.heap.symbols.intern_cl("CONDITION"));
        }
        let mut cpl = vec![class_id];
        let mut slots = Vec::new();
        let mut slot_initargs: Vec<Vec<SymbolId>> = Vec::new();
        let mut slot_class_owner: Vec<Option<rucl_core::ClassId>> = Vec::new();
        let mut class_slot_values: HashMap<SymbolId, Value> = HashMap::new();
        let mut slot_initfuncs: Vec<Option<Value>> = Vec::new();
        let mut default_initargs: Vec<(SymbolId, Value)> = Vec::new();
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
                for (idx, &(ps, pi, pv)) in parent_meta.slots.iter().enumerate() {
                    let p_fn = parent_meta.slot_initfuncs.get(idx).copied().flatten();
                    let p_ias = parent_meta
                        .slot_initargs
                        .get(idx)
                        .cloned()
                        .unwrap_or_else(|| pi.into_iter().collect());
                    let p_owner = parent_meta.slot_class_owner.get(idx).copied().flatten();
                    if let Some(ex) = slots.iter().position(|(existing_s, _, _)| *existing_s == ps)
                    {
                        for ia in p_ias {
                            if !slot_initargs[ex].contains(&ia) {
                                slot_initargs[ex].push(ia);
                            }
                        }
                    } else {
                        slots.push((ps, pi, pv));
                        slot_initargs.push(p_ias);
                        slot_class_owner.push(p_owner);
                        slot_initfuncs.push(p_fn);
                    }
                }
                for &(dk, dt) in &parent_meta.default_initargs {
                    if !default_initargs.iter().any(|(ek, _)| *ek == dk) {
                        default_initargs.push((dk, dt));
                    }
                }
            }
        }
        for root_name in ["STANDARD-OBJECT", "SLOT-OBJECT", "T"] {
            let r_val = self.heap.symbols.intern_cl(root_name);
            let r_sym = SymbolId(r_val.as_symbol_raw().unwrap());
            if let Some(&rcid) = self.class_by_name.get(&r_sym)
                && !cpl.contains(&rcid)
            {
                cpl.push(rcid);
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
                    slot_initargs.push(Vec::new());
                    slot_class_owner.push(None);
                    slot_initfuncs.push(None);
                }
            } else if let Ok(s_parts) = self.heap.list_to_vec(spec) {
                let s_sym = SymbolId(s_parts[0].as_symbol_raw().unwrap_or(0));
                let mut initargs = Vec::new();
                let mut initfunc = None;
                let mut allocation: Option<bool> = None; // Some(true)=:class, Some(false)=:instance
                let mut readers = Vec::new();
                let mut writers = Vec::new();
                let mut setf_writers = Vec::new();
                for pair in s_parts[1..].chunks(2) {
                    if pair.len() == 2
                        && let Some(k_raw) = pair[0].as_symbol_raw()
                    {
                        match self.heap.symbols.name(SymbolId(k_raw)) {
                            "INITARG" => {
                                if let Some(ia_raw) = pair[1].as_symbol_raw() {
                                    let ia = SymbolId(ia_raw);
                                    if !initargs.contains(&ia) {
                                        initargs.push(ia);
                                    }
                                }
                            }
                            "ALLOCATION" => match self.designator_str(pair[1]).as_str() {
                                "CLASS" => allocation = Some(true),
                                "INSTANCE" => allocation = Some(false),
                                _ => {}
                            },
                            "INITFORM" => {
                                let fn_idx = self.closures.len() as u32;
                                self.closures.push(Closure {
                                    name: None,
                                    params: Rc::new(LambdaList::default()),
                                    body: Rc::new(vec![pair[1]]),
                                    env: env.clone(),
                                    docstring: None,
                                    call_count: 0,
                                    compiled_bc: None,
                                    upval_cells: Vec::new(),
                                });
                                initfunc = Some(Value::from_function(0, fn_idx));
                            }
                            "READER" => {
                                if let Some(acc_raw) = pair[1].as_symbol_raw() {
                                    readers.push(SymbolId(acc_raw));
                                }
                            }
                            "ACCESSOR" => {
                                if let Some(acc_raw) = pair[1].as_symbol_raw() {
                                    let sym = SymbolId(acc_raw);
                                    readers.push(sym);
                                    setf_writers.push(sym);
                                }
                            }
                            "WRITER" => {
                                if let Some(w_raw) = pair[1].as_symbol_raw() {
                                    writers.push(SymbolId(w_raw));
                                } else if let Some(base_sym) = self.parse_setf_fn_name(pair[1]) {
                                    setf_writers.push(base_sym);
                                }
                            }
                            _ => {}
                        }
                    }
                }
                let first_initarg = initargs.first().copied();
                let is_class_alloc = if let Some(existing_idx) =
                    slots.iter().position(|(es, _, _)| *es == s_sym)
                {
                    if slots[existing_idx].1.is_none() && first_initarg.is_some() {
                        slots[existing_idx].1 = first_initarg;
                    }
                    for &ia in &initargs {
                        if !slot_initargs[existing_idx].contains(&ia) {
                            slot_initargs[existing_idx].push(ia);
                        }
                    }
                    if let Some(is_cls) = allocation {
                        slot_class_owner[existing_idx] = if is_cls { Some(class_id) } else { None };
                    }
                    if initfunc.is_some() {
                        slots[existing_idx].2 = Value::UNBOUND;
                        slot_initfuncs[existing_idx] = initfunc;
                    }
                    slot_class_owner[existing_idx] == Some(class_id)
                } else {
                    let owner = if allocation == Some(true) {
                        Some(class_id)
                    } else {
                        None
                    };
                    slots.push((s_sym, first_initarg, Value::UNBOUND));
                    slot_initargs.push(initargs);
                    slot_class_owner.push(owner);
                    slot_initfuncs.push(initfunc);
                    owner.is_some()
                };
                if is_class_alloc
                    && let Some(thunk) = initfunc
                    && !class_slot_values.contains_key(&s_sym)
                {
                    let mut init_env = LexicalEnv::new();
                    let v = self.apply_function(thunk, &[], &mut init_env)?;
                    class_slot_values.insert(s_sym, v);
                }

                // Register `:reader`, `:writer`, and `:accessor` generic function methods!
                let obj_sym_val = self.heap.symbols.intern("OBJ");
                let obj_sym = SymbolId(obj_sym_val.as_symbol_raw().unwrap());
                let new_val_sym_val = self.heap.symbols.intern("NEW-VAL");
                let new_val_sym = SymbolId(new_val_sym_val.as_symbol_raw().unwrap());
                let sv_sym = self.heap.symbols.intern_cl("SLOT-VALUE");
                let setf_sym = self.heap.symbols.intern_cl("SETF");
                let quote_sym = self.heap.symbols.intern_cl("QUOTE");
                let quoted_slot = self
                    .heap
                    .list(&[quote_sym, Value::from_symbol_raw(s_sym.0)]);
                let reader_body = self.heap.list(&[sv_sym, obj_sym_val, quoted_slot]);
                let writer_place = self.heap.list(&[sv_sym, obj_sym_val, quoted_slot]);
                let writer_body = self.heap.list(&[setf_sym, writer_place, new_val_sym_val]);
                for acc_sym in readers {
                    self.invalidate_struct_fn(acc_sym);
                    let a_idx = self.closures.len() as u32;
                    self.closures.push(Closure {
                        name: Some(acc_sym),
                        params: Rc::new(LambdaList {
                            required: vec![ParamPattern::Symbol(obj_sym)],
                            ..LambdaList::default()
                        }),
                        body: Rc::new(vec![reader_body]),
                        env: LexicalEnv::new(),
                        docstring: None,
                        call_count: 0,
                        compiled_bc: None,
                        upval_cells: Vec::new(),
                    });
                    let gf_idx = self.ensure_generic_function(acc_sym);
                    self.add_or_replace_method(
                        gf_idx,
                        MethodEntry {
                            qualifier: MethodQualifier::Primary,
                            custom_qualifier: None,
                            specializers: vec![Some(class_id)],
                            eql_specializers: vec![None],
                            closure: Value::from_function(0, a_idx),
                        },
                    );
                }
                for w_sym in writers {
                    self.invalidate_struct_fn(w_sym);
                    let w_idx = self.closures.len() as u32;
                    self.closures.push(Closure {
                        name: Some(w_sym),
                        params: Rc::new(LambdaList {
                            required: vec![
                                ParamPattern::Symbol(new_val_sym),
                                ParamPattern::Symbol(obj_sym),
                            ],
                            ..LambdaList::default()
                        }),
                        body: Rc::new(vec![writer_body]),
                        env: LexicalEnv::new(),
                        docstring: None,
                        call_count: 0,
                        compiled_bc: None,
                        upval_cells: Vec::new(),
                    });
                    let gf_idx = self.ensure_generic_function(w_sym);
                    self.add_or_replace_method(
                        gf_idx,
                        MethodEntry {
                            qualifier: MethodQualifier::Primary,
                            custom_qualifier: None,
                            specializers: vec![None, Some(class_id)],
                            eql_specializers: vec![None, None],
                            closure: Value::from_function(0, w_idx),
                        },
                    );
                }
                for base_sym in setf_writers {
                    self.accessor_slots.insert(base_sym, s_sym);
                    self.invalidate_struct_fn(base_sym);
                    let w_idx = self.closures.len() as u32;
                    self.closures.push(Closure {
                        name: None,
                        params: Rc::new(LambdaList {
                            required: vec![
                                ParamPattern::Symbol(new_val_sym),
                                ParamPattern::Symbol(obj_sym),
                            ],
                            ..LambdaList::default()
                        }),
                        body: Rc::new(vec![writer_body]),
                        env: LexicalEnv::new(),
                        docstring: None,
                        call_count: 0,
                        compiled_bc: None,
                        upval_cells: Vec::new(),
                    });
                    let gf_idx = self.ensure_setf_generic_function(base_sym);
                    self.add_or_replace_method(
                        gf_idx,
                        MethodEntry {
                            qualifier: MethodQualifier::Primary,
                            custom_qualifier: None,
                            specializers: vec![None, Some(class_id)],
                            eql_specializers: vec![None, None],
                            closure: Value::from_function(0, w_idx),
                        },
                    );
                }
            }
        }

        for opt in &parts[3..] {
            if let Ok(opt_items) = self.heap.list_to_vec(*opt)
                && let Some(head_raw) = opt_items.first().and_then(|v| v.as_symbol_raw())
                && self.heap.symbols.name(SymbolId(head_raw)) == "DEFAULT-INITARGS"
            {
                for pair in opt_items[1..].chunks(2) {
                    if pair.len() == 2
                        && let Some(kw_raw) = pair[0].as_symbol_raw()
                    {
                        let kw_sym = SymbolId(kw_raw);
                        let fn_idx = self.closures.len() as u32;
                        self.closures.push(Closure {
                            name: None,
                            params: Rc::new(LambdaList::default()),
                            body: Rc::new(vec![pair[1]]),
                            env: env.clone(),
                            docstring: None,
                            call_count: 0,
                            compiled_bc: None,
                            upval_cells: Vec::new(),
                        });
                        let thunk = Value::from_function(0, fn_idx);
                        if let Some(pos) = default_initargs.iter().position(|(k, _)| *k == kw_sym) {
                            default_initargs[pos].1 = thunk;
                        } else {
                            default_initargs.push((kw_sym, thunk));
                        }
                    }
                }
            }
        }

        let existing_obj = self
            .class_by_name
            .get(&class_sym)
            .and_then(|&cid| self.classes.get(cid.0 as usize))
            .map(|m| m.class_object)
            .filter(|v| !v.is_nil());
        self.classes.push(ClassMeta {
            id: class_id,
            name: class_sym,
            class_object: existing_obj.unwrap_or(Value::NIL),
            cpl,
            read_only_slots: vec![false; slots.len()],
            struct_initforms: Vec::new(),
            slot_initfuncs,
            slots,
            slot_initargs,
            slot_class_owner,
            class_slot_values,
            default_initargs,
        });
        self.class_by_name.insert(class_sym, class_id);
        let class_obj = if let Some(prev_obj) = existing_obj {
            if let Some((_, inst_idx)) = prev_obj.as_instance() {
                self.class_id_by_object.insert(inst_idx, class_id);
            }
            prev_obj
        } else {
            self.init_class_object(class_id, "STANDARD-CLASS")
        };
        for gf in &mut self.generics {
            gf.dispatch_cache.clear();
            gf.gf_epoch = gf.gf_epoch.wrapping_add(1);
        }
        Ok(class_obj)
    }

    /// Returns `true` if `sym` belongs to an accelerated ecosystem package and is
    /// already bound to a native Rust intrinsic (`kind == 1`), so Lisp `DEFUN`,
    /// `DEFGENERIC`, or `DEFMETHOD` redefinitions will not overwrite it.
    fn is_protected_intrinsic(&self, sym: SymbolId) -> bool {
        let existing = self.heap.symbols.get(sym);
        self.accelerated_pkgs.contains(&existing.package)
            && existing.function.as_function().is_some_and(|(k, _)| k == 1)
    }

    pub(crate) fn is_ansi_special_operator_name(name: &str) -> bool {
        matches!(
            name,
            "BLOCK"
                | "CATCH"
                | "EVAL-WHEN"
                | "FLET"
                | "FUNCTION"
                | "GO"
                | "IF"
                | "LABELS"
                | "LET"
                | "LET*"
                | "LOAD-TIME-VALUE"
                | "LOCALLY"
                | "MACROLET"
                | "MULTIPLE-VALUE-CALL"
                | "MULTIPLE-VALUE-PROG1"
                | "PROGN"
                | "PROGV"
                | "QUOTE"
                | "RETURN-FROM"
                | "SETQ"
                | "SYMBOL-MACROLET"
                | "TAGBODY"
                | "THE"
                | "THROW"
                | "UNWIND-PROTECT"
        )
    }

    fn guard_generic_function_name(
        &self,
        gf_sym: SymbolId,
        site: Value,
    ) -> Result<(), ControlSignal> {
        let name = self.heap.symbols.name(gf_sym);
        if Self::is_ansi_special_operator_name(name) {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                &format!("{name} names a special operator, not a generic function"),
                site,
            ));
        }
        let existing = self.heap.symbols.get(gf_sym);
        if existing.is_macro {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                &format!("{name} names a macro, not a generic function"),
                site,
            ));
        }
        let is_gray_extensible_cl_stream =
            self.heap.symbols.get(gf_sym).package == self.heap.symbols.cl_pkg
                && matches!(
                    name,
                    "CLOSE"
                        | "OPEN-STREAM-P"
                        | "INPUT-STREAM-P"
                        | "OUTPUT-STREAM-P"
                        | "STREAM-ELEMENT-TYPE"
                );
        if self.heap.symbols.current_pkg != self.heap.symbols.cl_pkg
            && !is_gray_extensible_cl_stream
            && existing.function.as_function().is_some_and(|(k, _)| k != 3)
        {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                &format!("{name} names an ordinary function, not a generic function"),
                site,
            ));
        }
        Ok(())
    }

    fn ensure_generic_function(&mut self, gf_sym: SymbolId) -> u32 {
        let existing_fn = self.heap.symbols.get(gf_sym).function;
        if let Some((3, gf_idx)) = existing_fn.as_function() {
            return gf_idx;
        }
        let mut methods = Vec::new();
        let mut max_spec_len = 0;
        let sym_pkg = self.heap.symbols.get(gf_sym).package;
        let sym_name = self.heap.symbols.name(gf_sym);
        if sym_pkg == self.heap.symbols.cl_pkg
            && existing_fn.as_function().is_some_and(|(k, _)| k == 1)
            && matches!(
                sym_name,
                "CLOSE"
                    | "OPEN-STREAM-P"
                    | "INPUT-STREAM-P"
                    | "OUTPUT-STREAM-P"
                    | "STREAM-ELEMENT-TYPE"
            )
        {
            methods.push(MethodEntry {
                qualifier: MethodQualifier::Primary,
                custom_qualifier: None,
                specializers: vec![None],
                eql_specializers: vec![None],
                closure: existing_fn,
            });
            max_spec_len = 1;
        }
        let gf_idx = self.generics.len() as u32;
        self.generics.push(GenericFunction {
            name: gf_sym,
            methods,
            max_spec_len,
            has_eql_specializers: false,
            method_combination: None,
            dispatch_cache: Vec::new(),
            gf_epoch: 0,
        });
        self.heap.symbols.get_mut(gf_sym).function = Value::from_function(3, gf_idx);
        gf_idx
    }

    fn ensure_setf_generic_function(&mut self, base_sym: SymbolId) -> u32 {
        if let Some((3, gf_idx)) = self
            .setf_functions
            .get(&base_sym)
            .and_then(|v| v.as_function())
        {
            return gf_idx;
        }
        let gf_idx = self.generics.len() as u32;
        self.generics.push(GenericFunction {
            name: base_sym,
            methods: Vec::new(),
            max_spec_len: 0,
            has_eql_specializers: false,
            method_combination: None,
            dispatch_cache: Vec::new(),
            gf_epoch: 0,
        });
        self.setf_functions
            .insert(base_sym, Value::from_function(3, gf_idx));
        gf_idx
    }

    fn add_or_replace_method(&mut self, gf_idx: u32, entry: MethodEntry) {
        let existing_idx = self.generics[gf_idx as usize].methods.iter().position(|m| {
            if m.qualifier != entry.qualifier
                || m.custom_qualifier != entry.custom_qualifier
                || m.specializers != entry.specializers
                || m.eql_specializers.len() != entry.eql_specializers.len()
            {
                return false;
            }
            m.eql_specializers
                .iter()
                .zip(entry.eql_specializers.iter())
                .all(|(a, b)| match (a, b) {
                    (Some(va), Some(vb)) => self.values_eql(*va, *vb),
                    (None, None) => true,
                    _ => false,
                })
        });
        let gf = &mut self.generics[gf_idx as usize];
        if let Some(ei) = existing_idx {
            gf.methods[ei].closure = entry.closure;
        } else {
            gf.methods.push(entry);
        }
        gf.max_spec_len = gf
            .methods
            .iter()
            .map(|m| m.specializers.len())
            .max()
            .unwrap_or(0)
            .min(255) as u8;
        gf.has_eql_specializers = gf
            .methods
            .iter()
            .any(|m| m.eql_specializers.iter().any(Option::is_some));
        gf.dispatch_cache.clear();
        gf.gf_epoch = gf.gf_epoch.wrapping_add(1);
    }

    fn eval_defgeneric(
        &mut self,
        tail: Value,
        env: &mut LexicalEnv,
        form: Value,
    ) -> Result<Value, ControlSignal> {
        let parts = self
            .heap
            .list_to_vec(tail)
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
        if parts.is_empty() {
            return Err(self.make_error("PROGRAM-ERROR", "DEFGENERIC missing name", form));
        }
        let gf_sym = SymbolId(parts[0].as_symbol_raw().unwrap_or(0));
        if parts[0]
            .as_symbol_raw()
            .is_some_and(|raw| self.is_protected_intrinsic(SymbolId(raw)))
        {
            return Ok(parts[0]);
        }
        self.guard_generic_function_name(gf_sym, form)?;
        self.invalidate_struct_fn(gf_sym);
        let gf_idx = self.ensure_generic_function(gf_sym);
        for &opt in parts.iter().skip(2) {
            if let Ok(clause) = self.heap.list_to_vec(opt)
                && let Some(head_raw) = clause.first().and_then(|v| v.as_symbol_raw())
            {
                match self.heap.symbols.name(SymbolId(head_raw)) {
                    "METHOD-COMBINATION" if clause.len() >= 2 => {
                        if let Some(op_raw) = clause[1].as_symbol_raw() {
                            let op_sym = SymbolId(op_raw);
                            let msl = clause
                                .get(2)
                                .and_then(|v| v.as_symbol_raw())
                                .is_some_and(|r| {
                                    self.heap.symbols.name(SymbolId(r)) == "MOST-SPECIFIC-LAST"
                                });
                            self.generics[gf_idx as usize].method_combination =
                                Some((op_sym, msl));
                            self.generics[gf_idx as usize].dispatch_cache.clear();
                        }
                    }
                    "METHOD" => {
                        let rest_list = self.heap.list(&clause[1..]);
                        let method_tail = self.heap.cons(parts[0], rest_list);
                        self.eval_defmethod(method_tail, env, opt)?;
                    }
                    _ => {}
                }
            }
        }
        Ok(Value::from_function(3, gf_idx))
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
        if parts[0]
            .as_symbol_raw()
            .is_some_and(|raw| self.is_protected_intrinsic(SymbolId(raw)))
        {
            return Ok(parts[0]);
        }
        self.invalidate_struct_fn(gf_sym);
        let gf_idx = self.ensure_generic_function(gf_sym);

        // Check for optional method qualifier (`:BEFORE`, `:AFTER`, `:AROUND`, or custom operator qualifier)
        let (qualifier, custom_qualifier, ll_idx) = if !parts[1].is_nil()
            && let Some(q_raw) = parts[1].as_symbol_raw()
        {
            match self.heap.symbols.name(SymbolId(q_raw)) {
                "BEFORE" => (MethodQualifier::Before, None, 2),
                "AFTER" => (MethodQualifier::After, None, 2),
                "AROUND" => (MethodQualifier::Around, None, 2),
                _ => (MethodQualifier::Primary, Some(SymbolId(q_raw)), 2),
            }
        } else {
            (MethodQualifier::Primary, None, 1)
        };

        // Parse specialized lambda list `((s circle) ...)`
        let raw_params = self
            .heap
            .list_to_vec(parts[ll_idx])
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, parts[ll_idx]))?;
        let mut specializers: Vec<Option<rucl_core::ClassId>> = Vec::new();
        let mut eql_specializers: Vec<Option<Value>> = Vec::new();
        let mut clean_params = Vec::new();
        let mut seen_ll_kw = false;
        let mut has_key_kw = false;
        let mut has_aok_kw = false;
        let mut aux_pos: Option<usize> = None;
        for p in raw_params {
            if let Some(s) = p.as_symbol_raw()
                && matches!(
                    self.heap.symbols.name(SymbolId(s)),
                    "&OPTIONAL" | "&REST" | "&BODY" | "&KEY" | "&ALLOW-OTHER-KEYS" | "&AUX"
                )
            {
                let kw_name = self.heap.symbols.name(SymbolId(s));
                if kw_name == "&KEY" {
                    has_key_kw = true;
                } else if kw_name == "&ALLOW-OTHER-KEYS" {
                    has_aok_kw = true;
                } else if kw_name == "&AUX" && aux_pos.is_none() {
                    aux_pos = Some(clean_params.len());
                }
                seen_ll_kw = true;
                clean_params.push(p);
                continue;
            }
            if !seen_ll_kw {
                if let Ok(spec_pair) = self.heap.list_to_vec(p)
                    && spec_pair.len() == 2
                {
                    clean_params.push(spec_pair[0]);
                    if let Some(cls_cid) = self.resolve_class_id(spec_pair[1]) {
                        let t_sym = self.heap.symbols.find_in(self.heap.symbols.cl_pkg, "T");
                        if Some(self.classes[cls_cid.0 as usize].name) == t_sym {
                            specializers.push(None);
                        } else {
                            specializers.push(Some(cls_cid));
                        }
                        eql_specializers.push(None);
                    } else if let Some(cls_raw) = spec_pair[1].as_symbol_raw() {
                        let cls_sym = SymbolId(cls_raw);
                        if self.heap.symbols.name(cls_sym) == "T" {
                            specializers.push(None);
                        } else {
                            specializers.push(self.class_by_name.get(&cls_sym).copied());
                        }
                        eql_specializers.push(None);
                    } else if let Ok(eql_parts) = self.heap.list_to_vec(spec_pair[1])
                        && eql_parts.len() == 2
                        && let Some(op_raw) = eql_parts[0].as_symbol_raw()
                        && self.heap.symbols.name(SymbolId(op_raw)) == "EQL"
                    {
                        specializers.push(None);
                        eql_specializers.push(Some(self.eval(eql_parts[1], env)?));
                    } else {
                        specializers.push(None);
                        eql_specializers.push(None);
                    }
                } else {
                    clean_params.push(p);
                    specializers.push(None);
                    eql_specializers.push(None);
                }
            } else {
                clean_params.push(p);
            }
        }
        if has_key_kw
            && !has_aok_kw
            && matches!(
                self.heap.symbols.name(gf_sym),
                "INITIALIZE-INSTANCE"
                    | "REINITIALIZE-INSTANCE"
                    | "SHARED-INITIALIZE"
                    | "UPDATE-INSTANCE-FOR-REDEFINED-CLASS"
                    | "UPDATE-INSTANCE-FOR-DIFFERENT-CLASS"
            )
        {
            let aok_sym = self.heap.symbols.intern_cl("&ALLOW-OTHER-KEYS");
            let insert_at = aux_pos.unwrap_or(clean_params.len());
            clean_params.insert(insert_at, aok_sym);
        }
        let clean_param_list = self.heap.list(&clean_params);
        let mut lambda_parts = vec![clean_param_list];
        lambda_parts.extend_from_slice(&parts[ll_idx + 1..]);
        let lambda_tail = self.heap.list(&lambda_parts);
        let closure_val = self.make_closure(Some(gf_sym), lambda_tail, env)?;

        self.add_or_replace_method(
            gf_idx,
            MethodEntry {
                qualifier,
                custom_qualifier,
                specializers,
                eql_specializers,
                closure: closure_val,
            },
        );
        self.maybe_compile_closure_eager(closure_val);
        Ok(parts[0])
    }

    fn write_instance_slot(
        &mut self,
        inst: Value,
        slot_sym: SymbolId,
        new_val: Value,
        place: Value,
    ) -> Result<(), ControlSignal> {
        let (class_id, _) = self
            .instance_class_and_idx(inst)
            .ok_or_else(|| self.make_error("TYPE-ERROR", "Expected INSTANCE", inst))?;
        let slot_name = self.heap.symbols.name(slot_sym);
        let meta = &self.classes[class_id.0 as usize];
        if let Some(slot_idx) = meta
            .slots
            .iter()
            .position(|(s, _, _)| *s == slot_sym || self.heap.symbols.name(*s) == slot_name)
        {
            if meta.read_only_slots.get(slot_idx).copied().unwrap_or(false) {
                return Err(self.make_error(
                    "PROGRAM-ERROR",
                    &format!("Cannot modify read-only slot {slot_name}"),
                    place,
                ));
            }
            let canon_sym = meta.slots[slot_idx].0;
            let rec = (self.debug_flags & DEBUG_FLAG_RECORD) != 0;
            let old_val = if rec {
                if let Some(owner_cid) = meta.slot_class_owner.get(slot_idx).copied().flatten() {
                    self.classes[owner_cid.0 as usize]
                        .class_slot_values
                        .get(&canon_sym)
                        .copied()
                        .unwrap_or(Value::UNBOUND)
                } else {
                    self.heap.instance_slot(inst, slot_idx).unwrap_or(Value::UNBOUND)
                }
            } else {
                Value::UNBOUND
            };
            if let Some(owner_cid) = meta.slot_class_owner.get(slot_idx).copied().flatten() {
                self.classes[owner_cid.0 as usize]
                    .class_slot_values
                    .insert(canon_sym, new_val);
            } else {
                self.heap.set_instance_slot(inst, slot_idx, new_val);
            }
            if rec {
                let target = self.heap.symbols.name(canon_sym).to_string();
                self.record_heap_write(target, old_val, new_val)?;
            }
        }
        Ok(())
    }

    #[inline]
    fn set_symbol_var(
        &mut self,
        sym: SymbolId,
        val: Value,
        env: &mut LexicalEnv,
    ) -> Result<(), ControlSignal> {
        let is_special = self.heap.symbols.get(sym).is_special || env.is_locally_special(sym);
        if (self.debug_flags & DEBUG_FLAG_RECORD) != 0 {
            let old_val = if !is_special {
                env.lookup_var(sym)
                    .unwrap_or_else(|| self.heap.symbols.get(sym).value)
            } else {
                self.heap.symbols.get(sym).value
            };
            if !is_special && env.set_var(sym, val) {
                let name = self.heap.symbols.name(sym).to_string();
                self.record_var_write(name, old_val, val)?;
            } else {
                self.heap.symbols.get_mut(sym).value = val;
                let name = self.symbol_display_name(sym);
                self.record_var_write(name, old_val, val)?;
            }
            return Ok(());
        }
        if !is_special && env.set_var(sym, val) {
            // updated lexical variable
        } else {
            self.heap.symbols.get_mut(sym).value = val;
        }
        Ok(())
    }

    fn add_or_sub_numbers(
        &mut self,
        lhs: Value,
        rhs: Value,
        sign: i64,
        env: &mut LexicalEnv,
    ) -> Result<Value, ControlSignal> {
        if let (Some(a), Some(b)) = (lhs.as_fixnum(), rhs.as_fixnum())
            && let Some(delta) = b.checked_mul(sign)
            && let Some(sum) = a.checked_add(delta)
            && (-(1_i64 << 60)..=(1_i64 << 60) - 1).contains(&sum)
        {
            return Ok(Value::from_fixnum(sum));
        }
        let op_sym_val = self
            .heap
            .symbols
            .intern_cl(if sign >= 0 { "+" } else { "-" });
        let op_fn = self
            .heap
            .symbols
            .get(SymbolId(op_sym_val.as_symbol_raw().unwrap_or(0)))
            .function;
        self.apply_function(op_fn, &[lhs, rhs], env)
    }

    fn write_array_elem_direct(
        &mut self,
        arr: Value,
        idx: usize,
        new_val: Value,
        site: Value,
    ) -> Result<(), ControlSignal> {
        let f_opt = new_val
            .as_fixnum()
            .map(|n| n as f64)
            .or_else(|| new_val.as_f32().map(|f| f as f64))
            .or_else(|| self.heap.get_f64(new_val));
        if let Some((sub, v_idx)) = arr.as_vector() {
            if sub == 1 {
                let ch = new_val.as_char().ok_or_else(|| {
                    self.make_error(
                        "TYPE-ERROR",
                        "String array element must be CHARACTER",
                        new_val,
                    )
                })?;
                return self
                    .heap
                    .set_char_at(arr, idx, ch)
                    .map_err(|m| self.make_error("INDEX-ERROR", &m, site));
            }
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
                SpecializedVector::I32(vec) => {
                    if idx < vec.len() {
                        vec[idx] = new_val.as_fixnum().unwrap_or(0) as i32;
                    }
                }
                SpecializedVector::U8(vec) => {
                    if idx < vec.len() {
                        vec[idx] = new_val.as_fixnum().unwrap_or(0) as u8;
                    }
                }
                SpecializedVector::String(_) => {}
            }
        }
        Ok(())
    }

    /// Read element `idx_val` from a vector, string, or displaced array (`AREF`/`SVREF`).
    pub(crate) fn read_array_elem(
        &mut self,
        arr: Value,
        idx_val: Value,
        site: Value,
    ) -> Result<Value, ControlSignal> {
        let idx = idx_val.as_fixnum().unwrap_or(0) as usize;
        let (target_arr, target_idx) = self.heap.resolve_displaced(arr, idx);
        if let Some((_, v_idx)) = target_arr.as_vector() {
            match &self.heap.vectors[v_idx as usize] {
                SpecializedVector::General(vec) => {
                    Ok(vec.get(target_idx).copied().unwrap_or(Value::NIL))
                }
                SpecializedVector::String(_) => {
                    let ch = self
                        .heap
                        .get_char_at(target_arr, target_idx)
                        .map_err(|m| self.make_error("INDEX-ERROR", &m, site))?;
                    Ok(Value::from_char(ch))
                }
                SpecializedVector::F64(vec) => {
                    let f = vec.get(target_idx).copied().unwrap_or(0.0);
                    Ok(self.heap.alloc_f64(f))
                }
                SpecializedVector::I32(vec) => Ok(Value::from_fixnum(i64::from(
                    vec.get(target_idx).copied().unwrap_or(0),
                ))),
                SpecializedVector::U8(vec) => Ok(Value::from_fixnum(i64::from(
                    vec.get(target_idx).copied().unwrap_or(0),
                ))),
            }
        } else if self.heap.is_str(target_arr) {
            let ch = self
                .heap
                .get_char_at(target_arr, target_idx)
                .map_err(|m| self.make_error("INDEX-ERROR", &m, site))?;
            Ok(Value::from_char(ch))
        } else {
            Err(self.make_error("TYPE-ERROR", "Expected an ARRAY", arr))
        }
    }

    /// Return active length of a proper list or vector/string sequence (`LENGTH`).
    pub(crate) fn list_nth(&mut self, n_val: Value, list: Value) -> Result<Value, ControlSignal> {
        let n = n_val.as_fixnum().filter(|&n| n >= 0).ok_or_else(|| {
            self.make_error("TYPE-ERROR", "Expected non-negative integer index", n_val)
        })?;
        let mut cur = list;
        for _ in 0..n {
            if let Some(cid) = cur.as_cons() {
                cur = self.heap.conses.cdr(cid);
            } else if cur.is_nil() {
                return Ok(Value::NIL);
            } else {
                return Err(self.make_error("TYPE-ERROR", "Expected LIST", list));
            }
        }
        self.heap
            .car(cur)
            .map_err(|m| self.make_error("TYPE-ERROR", &m, list))
    }

    pub(crate) fn list_last1(&self, list: Value) -> Value {
        if !list.is_cons() {
            return list;
        }
        let mut cur = list;
        while let Some(cid) = cur.as_cons() {
            let next = self.heap.conses.cdr(cid);
            if !next.is_cons() {
                return cur;
            }
            cur = next;
        }
        cur
    }

    pub(crate) fn seq_length(&mut self, v: Value) -> Result<Value, ControlSignal> {
        if v.is_list() {
            let mut cur = v;
            let mut count = 0_i64;
            while let Some(id) = cur.as_cons() {
                count += 1;
                cur = self.heap.conses.cdr(id);
            }
            if !cur.is_nil() {
                return Err(self.make_error(
                    "TYPE-ERROR",
                    &format!("Expected proper list, found dotted tail: {cur:?}"),
                    v,
                ));
            }
            Ok(Value::from_fixnum(count))
        } else if let Some(len) = self.heap.vector_active_len(v) {
            Ok(Value::from_fixnum(len as i64))
        } else {
            Err(self.make_error("TYPE-ERROR", "Not a sequence", v))
        }
    }

    /// Mutate an indexed sequence/array element (`kind`: `0`=array/bit, `1`=char/schar, `2`=elt).
    pub(crate) fn write_elem_place(
        &mut self,
        seq: Value,
        idx_val: Value,
        new_val: Value,
        kind: u8,
        site: Value,
    ) -> Result<Value, ControlSignal> {
        let idx =
            match kind {
                0 => idx_val.as_fixnum().unwrap_or(0) as usize,
                _ => idx_val.as_fixnum().filter(|&n| n >= 0).ok_or_else(|| {
                    self.make_error("TYPE-ERROR", "Expected non-negative index", site)
                })? as usize,
            };
        let rec = (self.debug_flags & DEBUG_FLAG_RECORD) != 0;
        let old_val = if rec {
            match kind {
                2 if seq.is_cons() => {
                    let mut cur = seq;
                    let mut found = Value::UNBOUND;
                    let mut ok = true;
                    for _ in 0..idx {
                        if let Some(cid) = cur.as_cons() {
                            cur = self.heap.conses.cdr(cid);
                        } else {
                            ok = false;
                            break;
                        }
                    }
                    if ok && let Some(cid) = cur.as_cons() {
                        found = self.heap.conses.car(cid);
                    }
                    found
                }
                _ => self
                    .read_array_elem(seq, Value::from_fixnum(idx as i64), site)
                    .unwrap_or(Value::UNBOUND),
            }
        } else {
            Value::UNBOUND
        };
        match kind {
            1 => {
                let ch = new_val
                    .as_char()
                    .ok_or_else(|| self.make_error("TYPE-ERROR", "Expected CHARACTER", new_val))?;
                self.heap
                    .set_char_at(seq, idx, ch)
                    .map_err(|m| self.make_error("INDEX-ERROR", &m, site))?;
            }
            2 if seq.is_cons() => {
                let mut cur = seq;
                for _ in 0..idx {
                    let Some(cid) = cur.as_cons() else {
                        return Err(self.make_error(
                            "INDEX-ERROR",
                            "List index out of bounds",
                            site,
                        ));
                    };
                    cur = self.heap.conses.cdr(cid);
                }
                let Some(cid) = cur.as_cons() else {
                    return Err(self.make_error("INDEX-ERROR", "List index out of bounds", site));
                };
                self.heap.conses.set_car(cid, new_val);
            }
            _ => {
                self.write_array_elem(seq, idx, new_val, site)?;
            }
        }
        if rec {
            self.record_heap_write(format!("SEQ[{idx}]"), old_val, new_val)?;
        }
        Ok(new_val)
    }

    fn write_array_elem(
        &mut self,
        arr: Value,
        idx: usize,
        new_val: Value,
        site: Value,
    ) -> Result<(), ControlSignal> {
        let (root_arr, root_idx) = self.heap.resolve_displaced(arr, idx);
        self.write_array_elem_direct(arr, idx, new_val, site)?;
        if root_arr != arr || root_idx != idx {
            self.write_array_elem_direct(root_arr, root_idx, new_val, site)?;
        }
        Ok(())
    }

    pub(crate) fn parse_list_place(name: &str) -> Option<Vec<bool>> {
        let ord_cdrs = match name {
            "SECOND" => Some(1),
            "THIRD" => Some(2),
            "FOURTH" => Some(3),
            "FIFTH" => Some(4),
            "SIXTH" => Some(5),
            "SEVENTH" => Some(6),
            "EIGHTH" => Some(7),
            "NINTH" => Some(8),
            "TENTH" => Some(9),
            _ => None,
        };
        if let Some(n) = ord_cdrs {
            let mut ops = Vec::with_capacity(1 + n);
            ops.push(true);
            ops.resize(1 + n, false);
            return Some(ops);
        }
        let mid = name.strip_prefix('C')?.strip_suffix('R')?;
        if (2..=4).contains(&mid.len()) && mid.bytes().all(|b| b == b'A' || b == b'D') {
            return Some(mid.bytes().map(|b| b == b'A').collect());
        }
        None
    }

    pub(crate) fn get_setf_expansion_parts(
        &mut self,
        place: Value,
        env: &mut LexicalEnv,
    ) -> Result<SetfExpansion, ControlSignal> {
        if let Some(sym_raw) = place.as_symbol_raw() {
            if let Some(sm) = env.lookup_symbol_macro(SymbolId(sym_raw)) {
                return self.get_setf_expansion_parts(sm, env);
            }
            let store_var = self.gensym_val("NEW");
            let setq_sym = self.heap.symbols.intern_cl("SETQ");
            let writer = self.heap.list(&[setq_sym, place, store_var]);
            return Ok((Vec::new(), Vec::new(), vec![store_var], writer, place));
        }

        let p_items = self
            .heap
            .list_to_vec(place)
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, place))?;
        let Some(op_raw) = p_items.first().and_then(|v| v.as_symbol_raw()) else {
            return Err(self.make_error("PROGRAM-ERROR", "Invalid SETF place", place));
        };
        let op_sym = SymbolId(op_raw);
        if self.heap.symbols.name(op_sym) == "THE" && p_items.len() == 3 {
            return self.get_setf_expansion_parts(p_items[2], env);
        }

        if let Some(&expander_fn) = self.setf_expanders.get(&op_sym) {
            if let Some((4, n_idx)) = expander_fn.as_function() {
                match self.native_closures[n_idx as usize].clone() {
                    NativeClosure::ShortDefsetf { update_fn } => {
                        let mut dummies = Vec::with_capacity(p_items.len().saturating_sub(1));
                        for _ in 1..p_items.len() {
                            dummies.push(self.gensym_val("G"));
                        }
                        let vals = p_items[1..].to_vec();
                        let store_var = self.gensym_val("NEW");
                        let mut reader_args = Vec::with_capacity(1 + dummies.len());
                        reader_args.push(p_items[0]);
                        reader_args.extend_from_slice(&dummies);
                        let reader = self.heap.list(&reader_args);
                        let mut writer_args = Vec::with_capacity(2 + dummies.len());
                        writer_args.push(update_fn);
                        writer_args.extend_from_slice(&dummies);
                        writer_args.push(store_var);
                        let writer = self.heap.list(&writer_args);
                        return Ok((dummies, vals, vec![store_var], writer, reader));
                    }
                    NativeClosure::LongDefsetf {
                        op_sym: df_sym,
                        params,
                        store_syms,
                        body,
                        env: df_env,
                    } => {
                        let mut dummies = Vec::with_capacity(p_items.len().saturating_sub(1));
                        for _ in 1..p_items.len() {
                            dummies.push(self.gensym_val("G"));
                        }
                        let vals = p_items[1..].to_vec();
                        let dummies_list = self.heap.list(&dummies);
                        let mut call_env = df_env;
                        let mut dynamic_restores = Vec::new();
                        self.bind_destructuring_value(
                            &params,
                            dummies_list,
                            None,
                            &mut call_env,
                            &mut dynamic_restores,
                            place,
                        )?;
                        let mut store_vars = Vec::with_capacity(store_syms.len());
                        for &s_sym in &store_syms {
                            let s_var = self.gensym_val("NEW");
                            call_env.bind_var(s_sym, s_var);
                            store_vars.push(s_var);
                        }
                        let writer = self.exec_closure_body(
                            Some(df_sym),
                            &body,
                            &mut call_env,
                            dynamic_restores,
                        )?;
                        let mut reader_args = Vec::with_capacity(1 + dummies.len());
                        reader_args.push(p_items[0]);
                        reader_args.extend_from_slice(&dummies);
                        let reader = self.heap.list(&reader_args);
                        return Ok((dummies, vals, store_vars, writer, reader));
                    }
                    _ => {}
                }
            }
            let tail = self.heap.cdr(place).unwrap_or(Value::NIL);
            let _ = self.invoke_macro_expander(expander_fn, place, tail, env)?;
            let mvs = std::mem::take(&mut self.multiple_values);
            if mvs.len() < 5 {
                return Err(self.make_error(
                    "PROGRAM-ERROR",
                    "SETF expander must return 5 values",
                    place,
                ));
            }
            let dummies = self
                .heap
                .list_to_vec(mvs[0])
                .map_err(|m| self.make_error("PROGRAM-ERROR", &m, mvs[0]))?;
            let vals = self
                .heap
                .list_to_vec(mvs[1])
                .map_err(|m| self.make_error("PROGRAM-ERROR", &m, mvs[1]))?;
            let store_vars = self
                .heap
                .list_to_vec(mvs[2])
                .map_err(|m| self.make_error("PROGRAM-ERROR", &m, mvs[2]))?;
            return Ok((dummies, vals, store_vars, mvs[3], mvs[4]));
        }

        let op_name = self.heap.symbols.name(op_sym).to_string();
        if op_name == "VALUES" {
            let mut all_dummies = Vec::new();
            let mut all_vals = Vec::new();
            let mut all_stores = Vec::with_capacity(p_items.len().saturating_sub(1));
            let mut all_readers = Vec::with_capacity(p_items.len().saturating_sub(1));
            let mut sub_writers = Vec::with_capacity(p_items.len().saturating_sub(1));
            let let_sym = self.heap.symbols.intern_cl("LET");
            for &sub_place in &p_items[1..] {
                let (dummies, vals, stores, writer, reader) =
                    self.get_setf_expansion_parts(sub_place, env)?;
                all_dummies.extend(dummies);
                all_vals.extend(vals);
                let top_store = self.gensym_val("NEW");
                all_stores.push(top_store);
                all_readers.push(reader);
                if stores.is_empty() {
                    sub_writers.push(writer);
                } else {
                    let mut bindings = Vec::with_capacity(stores.len());
                    for (idx, &s_var) in stores.iter().enumerate() {
                        let init = if idx == 0 { top_store } else { Value::NIL };
                        bindings.push(self.heap.list(&[s_var, init]));
                    }
                    let bindings_list = self.heap.list(&bindings);
                    sub_writers.push(self.heap.list(&[let_sym, bindings_list, writer]));
                }
            }
            let values_sym = self.heap.symbols.intern_cl("VALUES");
            let progn_sym = self.heap.symbols.intern_cl("PROGN");
            let mut reader_items = Vec::with_capacity(1 + all_readers.len());
            reader_items.push(values_sym);
            reader_items.extend_from_slice(&all_readers);
            let reader = self.heap.list(&reader_items);

            let mut ret_items = Vec::with_capacity(1 + all_stores.len());
            ret_items.push(values_sym);
            ret_items.extend_from_slice(&all_stores);
            let ret_values = self.heap.list(&ret_items);

            let mut writer_items = Vec::with_capacity(2 + sub_writers.len());
            writer_items.push(progn_sym);
            writer_items.extend(sub_writers);
            writer_items.push(ret_values);
            let writer = self.heap.list(&writer_items);
            return Ok((all_dummies, all_vals, all_stores, writer, reader));
        }

        let is_builtin_place = matches!(
            op_name.as_str(),
            "CAR"
                | "FIRST"
                | "CDR"
                | "REST"
                | "AREF"
                | "ROW-MAJOR-AREF"
                | "SVREF"
                | "BIT"
                | "SBIT"
                | "CHAR"
                | "SCHAR"
                | "FILL-POINTER"
                | "ELT"
                | "NTH"
                | "GETHASH"
                | "SLOT-VALUE"
                | "GET"
                | "SYMBOL-PLIST"
                | "SYMBOL-VALUE"
                | "SYMBOL-FUNCTION"
                | "FDEFINITION"
                | "MACRO-FUNCTION"
                | "COMPILER-MACRO-FUNCTION"
                | "DOCUMENTATION"
                | "CLASS-NAME"
                | "FIND-CLASS"
                | "LOGICAL-PATHNAME-TRANSLATIONS"
        ) || Self::parse_list_place(&op_name).is_some();
        if is_builtin_place
            || self.setf_functions.contains_key(&op_sym)
            || self.accessor_slots.contains_key(&op_sym)
        {
            let mut dummies = Vec::with_capacity(p_items.len().saturating_sub(1));
            for _ in 1..p_items.len() {
                dummies.push(self.gensym_val("G"));
            }
            let vals = p_items[1..].to_vec();
            let store_var = self.gensym_val("NEW");
            let mut reader_args = Vec::with_capacity(1 + dummies.len());
            reader_args.push(p_items[0]);
            reader_args.extend_from_slice(&dummies);
            let reader = self.heap.list(&reader_args);
            let setf_sym = self.heap.symbols.intern_cl("SETF");
            let writer = self.heap.list(&[setf_sym, reader, store_var]);
            return Ok((dummies, vals, vec![store_var], writer, reader));
        }

        if op_name == "GETF" && p_items.len() >= 3 {
            let (mut dummies, mut vals, p_stores, p_writer, p_reader) =
                self.get_setf_expansion_parts(p_items[1], env)?;
            let g_ind = self.gensym_val("IND");
            dummies.push(g_ind);
            vals.push(p_items[2]);
            let mut reader_args = vec![p_items[0], p_reader, g_ind];
            if let Some(&def_expr) = p_items.get(3) {
                let g_def = self.gensym_val("DEF");
                dummies.push(g_def);
                vals.push(def_expr);
                reader_args.push(g_def);
            }
            let store_var = self.gensym_val("NEW");
            let reader = self.heap.list(&reader_args);
            let setf_sym = self.heap.symbols.intern_cl("SETF");
            let writer = if p_stores.len() == 1 {
                let direct_place = self.heap.list(&[p_items[0], p_reader, g_ind]);
                self.heap.list(&[setf_sym, direct_place, store_var])
            } else {
                p_writer
            };
            return Ok((dummies, vals, vec![store_var], writer, reader));
        }

        if self.heap.symbols.get(op_sym).is_macro {
            let (expanded, did) = self.macroexpand_1_step(place, env)?;
            if did {
                return self.get_setf_expansion_parts(expanded, env);
            }
        }

        Err(self.make_error(
            "PROGRAM-ERROR",
            &format!("Unsupported SETF place: {op_name}"),
            place,
        ))
    }

    fn eval_setf_expansion_write<F>(
        &mut self,
        place: Value,
        env: &mut LexicalEnv,
        compute_store_vals: F,
    ) -> Result<Value, ControlSignal>
    where
        F: FnOnce(&mut Self, &mut LexicalEnv, Value) -> Result<Vec<Value>, ControlSignal>,
    {
        let (dummies, vals, store_vars, writer, reader) =
            self.get_setf_expansion_parts(place, env)?;
        let mut sub_env = env.clone();
        for (&d, &v_form) in dummies.iter().zip(&vals) {
            let Some(d_raw) = d.as_symbol_raw() else {
                return Err(self.make_error("PROGRAM-ERROR", "SETF temp must be a symbol", d));
            };
            let val = self.eval(v_form, &mut sub_env)?;
            sub_env.bind_var(SymbolId(d_raw), val);
        }
        let store_vals = compute_store_vals(self, &mut sub_env, reader)?;
        for (idx, &s) in store_vars.iter().enumerate() {
            let Some(s_raw) = s.as_symbol_raw() else {
                return Err(self.make_error("PROGRAM-ERROR", "SETF store var must be a symbol", s));
            };
            let v = store_vals.get(idx).copied().unwrap_or(Value::NIL);
            sub_env.bind_var(SymbolId(s_raw), v);
        }
        self.eval(writer, &mut sub_env)
    }

    fn update_plist(items: &mut Vec<Value>, indicator: Value, new_val: Value) {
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
    }

    pub(crate) fn write_subseq_place(
        &mut self,
        seq: Value,
        start_val: Value,
        end_val: Value,
        new_val: Value,
        anchor: Value,
    ) -> Result<Option<Value>, ControlSignal> {
        let start =
            start_val.as_fixnum().filter(|&n| n >= 0).ok_or_else(|| {
                self.make_error("TYPE-ERROR", "SUBSEQ start must be >= 0", start_val)
            })? as usize;
        let end_opt = if end_val.is_nil() {
            None
        } else {
            Some(end_val.as_fixnum().filter(|&n| n >= 0).ok_or_else(|| {
                self.make_error(
                    "TYPE-ERROR",
                    "SUBSEQ end must be non-negative integer or NIL",
                    end_val,
                )
            })? as usize)
        };
        let rep_vals = self.sequence_elements(new_val)?;

        if seq.is_cons() {
            let mut cur = seq;
            for _ in 0..start {
                let Some(cid) = cur.as_cons() else {
                    return Err(self.make_error(
                        "INDEX-ERROR",
                        "SUBSEQ start out of bounds",
                        anchor,
                    ));
                };
                cur = self.heap.conses.cdr(cid);
            }
            let max_n = end_opt.map_or(rep_vals.len(), |e| {
                e.saturating_sub(start).min(rep_vals.len())
            });
            for &item in rep_vals.iter().take(max_n) {
                let Some(cid) = cur.as_cons() else {
                    break;
                };
                self.heap.conses.set_car(cid, item);
                cur = self.heap.conses.cdr(cid);
            }
            return Ok(None);
        }

        if seq.tag() == Tag::ShortStr {
            let mut chars: Vec<char> = self.heap.get_str(seq).unwrap_or_default().chars().collect();
            let stop = end_opt.unwrap_or(chars.len()).min(chars.len());
            let count = stop.saturating_sub(start).min(rep_vals.len());
            for (i, &rep) in rep_vals.iter().take(count).enumerate() {
                let Some(ch) = rep.as_char() else {
                    return Err(self.make_error(
                        "TYPE-ERROR",
                        "String SUBSEQ expects CHARACTER elements",
                        rep,
                    ));
                };
                chars[start + i] = ch;
            }
            let updated: String = chars.into_iter().collect();
            return Ok(Some(self.heap.alloc_mutable_string(updated)));
        }

        let target_len = self.heap.vector_active_len(seq).ok_or_else(|| {
            self.make_error("TYPE-ERROR", "Expected SEQUENCE for SETF SUBSEQ", seq)
        })?;
        let stop = end_opt.unwrap_or(target_len).min(target_len);
        let count = stop.saturating_sub(start).min(rep_vals.len());
        for (i, &val) in rep_vals.iter().take(count).enumerate() {
            self.write_array_elem(seq, start + i, val, anchor)?;
        }
        Ok(None)
    }

    fn eval_setf_pair(
        &mut self,
        place: Value,
        val_expr: Value,
        env: &mut LexicalEnv,
    ) -> Result<Value, ControlSignal> {
        if let Some(sym_raw) = place.as_symbol_raw() {
            let sym = SymbolId(sym_raw);
            if let Some(sm) = env.lookup_symbol_macro(sym) {
                return self.eval_setf_pair(sm, val_expr, env);
            }
            let new_val = self.eval(val_expr, env)?;
            self.set_symbol_var(sym, new_val, env)?;
            return Ok(new_val);
        }

        let p_items = self
            .heap
            .list_to_vec(place)
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, place))?;
        let Some(op_raw) = p_items.first().and_then(|v| v.as_symbol_raw()) else {
            return Err(self.make_error("PROGRAM-ERROR", "Invalid SETF place", place));
        };
        let op_sym = SymbolId(op_raw);

        if self.setf_expanders.contains_key(&op_sym) {
            return self.eval_setf_expansion_write(place, env, |vm, sub_env, _| {
                let primary = vm.eval(val_expr, sub_env)?;
                if vm.multiple_values.is_empty() {
                    Ok(vec![primary])
                } else {
                    Ok(std::mem::take(&mut vm.multiple_values))
                }
            });
        }

        let op = self.heap.symbols.name(op_sym).to_string();
        match op.as_str() {
            "CAR" | "FIRST" => {
                let target = self.eval(p_items[1], env)?;
                let new_val = self.eval(val_expr, env)?;
                let Some(cid) = target.as_cons() else {
                    return Err(self.make_error("TYPE-ERROR", "SETF CAR expects CONS", target));
                };
                let old_val = self.heap.conses.car(cid);
                self.heap.conses.set_car(cid, new_val);
                if (self.debug_flags & DEBUG_FLAG_RECORD) != 0 {
                    self.record_heap_write(format!("CONS#{}.CAR", cid.index), old_val, new_val)?;
                }
                Ok(new_val)
            }
            "CDR" | "REST" => {
                let target = self.eval(p_items[1], env)?;
                let new_val = self.eval(val_expr, env)?;
                let Some(cid) = target.as_cons() else {
                    return Err(self.make_error("TYPE-ERROR", "SETF CDR expects CONS", target));
                };
                let old_val = self.heap.conses.cdr(cid);
                self.heap.conses.set_cdr(cid, new_val);
                if (self.debug_flags & DEBUG_FLAG_RECORD) != 0 {
                    self.record_heap_write(format!("CONS#{}.CDR", cid.index), old_val, new_val)?;
                }
                Ok(new_val)
            }
            "ROW-MAJOR-AREF" => {
                let arr = self.eval(p_items[1], env)?;
                let idx_val = self.eval(p_items[2], env)?;
                let new_val = self.eval(val_expr, env)?;
                self.write_elem_place(arr, idx_val, new_val, 0, p_items[2])
            }
            "AREF" | "SVREF" | "BIT" | "SBIT" => {
                let arr = self.eval(p_items[1], env)?;
                if p_items.len() == 3 && self.heap.vector_dimensions(arr).is_none() {
                    let idx_val = self.eval(p_items[2], env)?;
                    let new_val = self.eval(val_expr, env)?;
                    self.write_elem_place(arr, idx_val, new_val, 0, p_items[2])
                } else {
                    let mut subscripts = Vec::with_capacity(p_items.len().saturating_sub(2));
                    for &sub_expr in &p_items[2..] {
                        let sv = self.eval(sub_expr, env)?;
                        let s = sv.as_fixnum().filter(|&n| n >= 0).ok_or_else(|| {
                            self.make_error("TYPE-ERROR", "Expected non-negative fixnum subscript", sv)
                        })? as usize;
                        subscripts.push(s);
                    }
                    let flat = self
                        .heap
                        .compute_row_major_index(arr, &subscripts)
                        .map_err(|m| self.make_error("ERROR", &m, arr))?;
                    let new_val = self.eval(val_expr, env)?;
                    self.write_elem_place(
                        arr,
                        Value::from_fixnum(flat as i64),
                        new_val,
                        0,
                        p_items.get(2).copied().unwrap_or(p_items[1]),
                    )
                }
            }
            "CHAR" | "SCHAR" => {
                let str_val = self.eval(p_items[1], env)?;
                let idx_val = self.eval(p_items[2], env)?;
                let new_val = self.eval(val_expr, env)?;
                self.write_elem_place(str_val, idx_val, new_val, 1, p_items[2])
            }
            "FILL-POINTER" => {
                let arr = self.eval(p_items[1], env)?;
                let new_val = self.eval(val_expr, env)?;
                let fp = new_val.as_fixnum().filter(|&n| n >= 0).ok_or_else(|| {
                    self.make_error(
                        "TYPE-ERROR",
                        "FILL-POINTER must be a non-negative integer",
                        new_val,
                    )
                })? as usize;
                self.heap
                    .set_vector_fill_pointer(arr, fp)
                    .map_err(|m| self.make_error("TYPE-ERROR", &m, arr))?;
                Ok(new_val)
            }
            "ELT" => {
                let seq = self.eval(p_items[1], env)?;
                let idx_val = self.eval(p_items[2], env)?;
                let new_val = self.eval(val_expr, env)?;
                self.write_elem_place(seq, idx_val, new_val, 2, p_items[2])
            }
            "NTH" => {
                let idx = self
                    .eval(p_items[1], env)?
                    .as_fixnum()
                    .filter(|&n| n >= 0)
                    .ok_or_else(|| {
                        self.make_error("TYPE-ERROR", "Expected non-negative index", p_items[1])
                    })? as usize;
                let mut cur = self.eval(p_items[2], env)?;
                let new_val = self.eval(val_expr, env)?;
                for _ in 0..idx {
                    let Some(cid) = cur.as_cons() else {
                        return Err(self.make_error(
                            "INDEX-ERROR",
                            "NTH index out of bounds",
                            p_items[1],
                        ));
                    };
                    cur = self.heap.conses.cdr(cid);
                }
                let Some(cid) = cur.as_cons() else {
                    return Err(self.make_error(
                        "INDEX-ERROR",
                        "NTH index out of bounds",
                        p_items[1],
                    ));
                };
                let old_val = self.heap.conses.car(cid);
                self.heap.conses.set_car(cid, new_val);
                if (self.debug_flags & DEBUG_FLAG_RECORD) != 0 {
                    self.record_heap_write(format!("CONS#{}.CAR", cid.index), old_val, new_val)?;
                }
                Ok(new_val)
            }
            "GETHASH" => {
                let key = self.eval(p_items[1], env)?;
                let ht = self.eval(p_items[2], env)?;
                if let Some(&def_expr) = p_items.get(3) {
                    let _ = self.eval(def_expr, env)?;
                }
                let new_val = self.eval(val_expr, env)?;
                let Some(ht_id) = self.heap.hash_table_id(ht) else {
                    return Err(self.make_error("TYPE-ERROR", "Expected HASH-TABLE", ht));
                };
                let rec = (self.debug_flags & DEBUG_FLAG_RECORD) != 0;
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
            "SLOT-VALUE" => {
                let inst = self.eval(p_items[1], env)?;
                let slot_val = self.eval(p_items[2], env)?;
                let new_val = self.eval(val_expr, env)?;
                let slot_sym = SymbolId(slot_val.as_symbol_raw().unwrap_or(0));
                self.write_instance_slot(inst, slot_sym, new_val, place)?;
                Ok(new_val)
            }
            "GET" => {
                if p_items.len() < 3 || p_items.len() > 4 {
                    return Err(self.make_error(
                        "PROGRAM-ERROR",
                        "GET requires 2 or 3 arguments",
                        place,
                    ));
                }
                let sym_val = self.eval(p_items[1], env)?;
                let indicator = self.eval(p_items[2], env)?;
                if let Some(&def_expr) = p_items.get(3) {
                    let _ = self.eval(def_expr, env)?;
                }
                let new_val = self.eval(val_expr, env)?;
                let Some(sr) = sym_val.as_symbol_raw() else {
                    return Err(self.make_error("TYPE-ERROR", "GET expects SYMBOL", sym_val));
                };
                let sym = SymbolId(sr);
                let old_plist = self.heap.symbols.get(sym).plist;
                let mut items = self.heap.list_to_vec(old_plist).unwrap_or_default();
                Self::update_plist(&mut items, indicator, new_val);
                let new_plist = self.heap.list(&items);
                self.heap.symbols.get_mut(sym).plist = new_plist;
                self.multiple_values.clear();
                Ok(new_val)
            }
            "GETF" => {
                let plist_place = p_items[1];
                let mut stored_val = Value::NIL;
                self.eval_setf_expansion_write(plist_place, env, |vm, sub_env, reader| {
                    let cur_plist = vm.eval(reader, sub_env)?;
                    let indicator = vm.eval(p_items[2], sub_env)?;
                    if let Some(&def_expr) = p_items.get(3) {
                        let _ = vm.eval(def_expr, sub_env)?;
                    }
                    let new_val = vm.eval(val_expr, sub_env)?;
                    stored_val = new_val;
                    let mut items = vm.heap.list_to_vec(cur_plist).unwrap_or_default();
                    Self::update_plist(&mut items, indicator, new_val);
                    Ok(vec![vm.heap.list(&items)])
                })?;
                Ok(stored_val)
            }
            "SYMBOL-PLIST" => {
                if p_items.len() != 2 {
                    return Err(self.make_error(
                        "PROGRAM-ERROR",
                        "SYMBOL-PLIST requires 1 argument",
                        place,
                    ));
                }
                let sym_val = self.eval(p_items[1], env)?;
                let new_val = self.eval(val_expr, env)?;
                let Some(sr) = sym_val.as_symbol_raw() else {
                    return Err(self.make_error(
                        "TYPE-ERROR",
                        "SYMBOL-PLIST expects SYMBOL",
                        sym_val,
                    ));
                };
                self.heap.symbols.get_mut(SymbolId(sr)).plist = new_val;
                self.multiple_values.clear();
                Ok(new_val)
            }
            "SYMBOL-VALUE" => {
                if p_items.len() != 2 {
                    return Err(self.make_error(
                        "PROGRAM-ERROR",
                        "SYMBOL-VALUE requires 1 argument",
                        place,
                    ));
                }
                let sym_val = self.eval(p_items[1], env)?;
                let new_val = self.eval(val_expr, env)?;
                let Some(sr) = sym_val.as_symbol_raw() else {
                    return Err(self.make_error(
                        "TYPE-ERROR",
                        "SYMBOL-VALUE expects SYMBOL",
                        sym_val,
                    ));
                };
                self.heap.symbols.get_mut(SymbolId(sr)).value = new_val;
                self.multiple_values.clear();
                Ok(new_val)
            }
            "SYMBOL-FUNCTION" => {
                if p_items.len() != 2 {
                    return Err(self.make_error(
                        "PROGRAM-ERROR",
                        "SYMBOL-FUNCTION requires 1 argument",
                        place,
                    ));
                }
                let sym_val = self.eval(p_items[1], env)?;
                let new_val = self.eval(val_expr, env)?;
                let Some(sr) = sym_val.as_symbol_raw() else {
                    return Err(self.make_error(
                        "TYPE-ERROR",
                        "SYMBOL-FUNCTION expects SYMBOL",
                        sym_val,
                    ));
                };
                let sym = SymbolId(sr);
                self.invalidate_struct_fn(sym);
                let entry = self.heap.symbols.get_mut(sym);
                entry.function = new_val;
                entry.is_macro = false;
                self.multiple_values.clear();
                Ok(new_val)
            }
            "FDEFINITION" => {
                let fn_spec = self.eval(p_items[1], env)?;
                let new_val = self.eval(val_expr, env)?;
                let Some((is_setf, base_sym)) = self.parse_fn_specifier(fn_spec) else {
                    return Err(self.make_error(
                        "TYPE-ERROR",
                        "FDEFINITION expects a function name",
                        fn_spec,
                    ));
                };
                if is_setf {
                    self.setf_functions.insert(base_sym, new_val);
                } else {
                    self.invalidate_struct_fn(base_sym);
                    let entry = self.heap.symbols.get_mut(base_sym);
                    entry.function = new_val;
                    entry.is_macro = false;
                }
                Ok(new_val)
            }
            "MACRO-FUNCTION" => {
                let sym_val = self.eval(p_items[1], env)?;
                let new_val = self.eval(val_expr, env)?;
                let Some(sym_raw) = sym_val.as_symbol_raw() else {
                    return Err(self.make_error("TYPE-ERROR", "Expected SYMBOL", sym_val));
                };
                let entry = self.heap.symbols.get_mut(SymbolId(sym_raw));
                if new_val.is_nil() {
                    entry.is_macro = false;
                    entry.function = Value::UNBOUND;
                } else {
                    entry.function = new_val;
                    entry.is_macro = true;
                }
                Ok(new_val)
            }
            "COMPILER-MACRO-FUNCTION" => {
                let fn_spec = self.eval(p_items[1], env)?;
                if let Some(&env_expr) = p_items.get(2) {
                    let _ = self.eval(env_expr, env)?;
                }
                let new_val = self.eval(val_expr, env)?;
                let Some(key) = self.parse_fn_specifier(fn_spec) else {
                    return Err(self.make_error(
                        "TYPE-ERROR",
                        "COMPILER-MACRO-FUNCTION expects a function name",
                        fn_spec,
                    ));
                };
                if new_val.is_nil() {
                    self.compiler_macros.remove(&key);
                } else {
                    self.compiler_macros.insert(key, new_val);
                }
                Ok(new_val)
            }
            "DOCUMENTATION" => {
                let obj = self.eval(p_items[1], env)?;
                let doc_ty = self.eval(p_items[2], env)?;
                let new_val = self.eval(val_expr, env)?;
                let doc_opt = if new_val.is_nil() {
                    None
                } else if let Some(s) = self.heap.get_str(new_val) {
                    Some(s)
                } else {
                    return Err(self.make_error(
                        "TYPE-ERROR",
                        "(SETF DOCUMENTATION) value must be a STRING or NIL",
                        new_val,
                    ));
                };
                self.set_documentation(obj, doc_ty, doc_opt);
                Ok(new_val)
            }
            "READTABLE-CASE" => {
                let rt_val = self.eval(p_items[1], env)?;
                let mode_val = self.eval(val_expr, env)?;
                let mode_ok = mode_val.as_symbol_raw().is_some_and(|sr| {
                    self.heap.symbols.is_keyword(SymbolId(sr))
                        && matches!(
                            self.heap.symbols.name(SymbolId(sr)),
                            "UPCASE" | "DOWNCASE" | "PRESERVE" | "INVERT"
                        )
                });
                if !mode_ok {
                    return Err(self.make_error(
                        "TYPE-ERROR",
                        "READTABLE-CASE must be :UPCASE, :DOWNCASE, :PRESERVE, or :INVERT",
                        mode_val,
                    ));
                }
                let rt_tag = self.heap.symbols.intern(":RUCL-READTABLE");
                let Some((0, rt_idx)) = rt_val.as_vector() else {
                    return Err(self.make_error("TYPE-ERROR", "Expected READTABLE", rt_val));
                };
                match self.heap.vectors.get_mut(rt_idx as usize) {
                    Some(SpecializedVector::General(vec))
                        if vec.len() >= 2 && vec[0] == rt_tag =>
                    {
                        vec[1] = mode_val;
                        Ok(mode_val)
                    }
                    _ => Err(self.make_error("TYPE-ERROR", "Expected READTABLE", rt_val)),
                }
            }
            "CLASS-NAME" if p_items.len() == 2 => {
                let cls_val = self.eval(p_items[1], env)?;
                let new_name = self.eval(val_expr, env)?;
                let Some(cid) = self.resolve_class_id(cls_val) else {
                    return Err(self.make_error("TYPE-ERROR", "Expected CLASS", cls_val));
                };
                let Some(sr) = new_name.as_symbol_raw() else {
                    return Err(self.make_error(
                        "TYPE-ERROR",
                        "CLASS-NAME must be a SYMBOL",
                        new_name,
                    ));
                };
                self.classes[cid.0 as usize].name = SymbolId(sr);
                Ok(new_name)
            }
            "FIND-CLASS" if p_items.len() >= 2 => {
                let name_val = self.eval(p_items[1], env)?;
                for &extra in &p_items[2..] {
                    let _ = self.eval(extra, env)?;
                }
                let new_val = self.eval(val_expr, env)?;
                let Some(sr) = name_val.as_symbol_raw() else {
                    return Err(self.make_error(
                        "TYPE-ERROR",
                        "FIND-CLASS name must be a SYMBOL",
                        name_val,
                    ));
                };
                let sym = SymbolId(sr);
                if new_val.is_nil() {
                    self.class_by_name.remove(&sym);
                } else {
                    let Some(cid) = self.resolve_class_id(new_val) else {
                        return Err(self.make_error("TYPE-ERROR", "Expected CLASS", new_val));
                    };
                    self.class_by_name.insert(sym, cid);
                }
                Ok(new_val)
            }
            "LOGICAL-PATHNAME-TRANSLATIONS" => {
                let host_val = self.eval(p_items[1], env)?;
                let new_val = self.eval(val_expr, env)?;
                let host_str = self
                    .is_real_str(host_val)
                    .then(|| self.heap.get_str(host_val))
                    .flatten()
                    .ok_or_else(|| {
                        self.make_error("TYPE-ERROR", "Expected host STRING", host_val)
                    })?;
                let mut pairs = Vec::new();
                let list = self
                    .heap
                    .list_to_vec(new_val)
                    .map_err(|m| self.make_error("TYPE-ERROR", &m, new_val))?;
                for item in list {
                    let elems = self
                        .heap
                        .list_to_vec(item)
                        .map_err(|m| self.make_error("TYPE-ERROR", &m, item))?;
                    if elems.len() >= 2 {
                        let from_s = self.pathspec_raw_str(elems[0])?;
                        let to_s = self.pathspec_raw_str(elems[1])?;
                        pairs.push((from_s, to_s));
                    }
                }
                self.logical_hosts
                    .insert(host_str.to_ascii_uppercase(), pairs);
                Ok(new_val)
            }
            "THE" if p_items.len() == 3 => self.eval_setf_pair(p_items[2], val_expr, env),
            "SUBSEQ" if p_items.len() >= 3 => {
                let seq = self.eval(p_items[1], env)?;
                let start_val = self.eval(p_items[2], env)?;
                let end_val = if let Some(&end_expr) = p_items.get(3) {
                    self.eval(end_expr, env)?
                } else {
                    Value::NIL
                };
                let new_val = self.eval(val_expr, env)?;
                if let Some(updated_seq) =
                    self.write_subseq_place(seq, start_val, end_val, new_val, place)?
                    && let Some(sym_raw) = p_items[1].as_symbol_raw()
                {
                    let sym = SymbolId(sym_raw);
                    if !env.set_var(sym, updated_seq) {
                        self.heap.symbols.get_mut(sym).value = updated_seq;
                    }
                }
                Ok(new_val)
            }
            "VALUES" => self.eval_setf_expansion_write(place, env, |vm, sub_env, _| {
                vm.multiple_values.clear();
                let primary = vm.eval(val_expr, sub_env)?;
                if vm.multiple_values.is_empty() {
                    Ok(vec![primary])
                } else {
                    Ok(std::mem::take(&mut vm.multiple_values))
                }
            }),
            _ => {
                if let Some(ops) = Self::parse_list_place(&op) {
                    if p_items.len() != 2 {
                        return Err(self.make_error(
                            "PROGRAM-ERROR",
                            "List accessor SETF expects 1 argument",
                            place,
                        ));
                    }
                    let mut cur = self.eval(p_items[1], env)?;
                    let new_val = self.eval(val_expr, env)?;
                    for &is_car in ops[1..].iter().rev() {
                        cur = if is_car {
                            self.heap.car(cur)
                        } else {
                            self.heap.cdr(cur)
                        }
                        .map_err(|m| self.make_error("TYPE-ERROR", &m, cur))?;
                    }
                    let Some(cid) = cur.as_cons() else {
                        return Err(self.make_error(
                            "TYPE-ERROR",
                            "SETF list place expects CONS",
                            cur,
                        ));
                    };
                    let old_val = if ops[0] {
                        let o = self.heap.conses.car(cid);
                        self.heap.conses.set_car(cid, new_val);
                        o
                    } else {
                        let o = self.heap.conses.cdr(cid);
                        self.heap.conses.set_cdr(cid, new_val);
                        o
                    };
                    if (self.debug_flags & DEBUG_FLAG_RECORD) != 0 {
                        let suffix = if ops[0] { "CAR" } else { "CDR" };
                        self.record_heap_write(format!("CONS#{}.{suffix}", cid.index), old_val, new_val)?;
                    }
                    return Ok(new_val);
                }
                if let Some(&setf_fn) = self.setf_functions.get(&op_sym) {
                    let mut sub_vals = Vec::with_capacity(p_items.len());
                    sub_vals.push(Value::NIL);
                    for &sub_expr in &p_items[1..] {
                        sub_vals.push(self.eval(sub_expr, env)?);
                    }
                    let new_val = self.eval(val_expr, env)?;
                    sub_vals[0] = new_val;
                    self.apply_function(setf_fn, &sub_vals, env)
                } else if let Some(&slot_sym) = self.accessor_slots.get(&op_sym) {
                    if p_items.len() != 2 {
                        return Err(self.make_error(
                            "PROGRAM-ERROR",
                            "Accessor SETF place requires 1 argument",
                            place,
                        ));
                    }
                    let inst = self.eval(p_items[1], env)?;
                    let new_val = self.eval(val_expr, env)?;
                    self.write_instance_slot(inst, slot_sym, new_val, place)?;
                    Ok(new_val)
                } else if self.heap.symbols.get(op_sym).is_macro {
                    let (expanded, did) = self.macroexpand_1_step(place, env)?;
                    if did {
                        return self.eval_setf_pair(expanded, val_expr, env);
                    }
                    Err(self.make_error(
                        "PROGRAM-ERROR",
                        &format!("Unsupported SETF place: {op}"),
                        place,
                    ))
                } else {
                    Err(self.make_error(
                        "PROGRAM-ERROR",
                        &format!("Unsupported SETF place: {op}"),
                        place,
                    ))
                }
            }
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
        if !args.len().is_multiple_of(2) {
            return Err(self.make_error("PROGRAM-ERROR", "SETF requires place/value pairs", form));
        }
        let mut last = Value::NIL;
        for pair in args.as_chunks::<2>().0 {
            last = self.eval_setf_pair(pair[0], pair[1], env)?;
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
        let delta_expr = rest.as_cons().map(|c1| self.heap.conses.car(c1));
        if let Some(sym_raw) = place.as_symbol_raw()
            && env.lookup_symbol_macro(SymbolId(sym_raw)).is_none()
        {
            let sym = SymbolId(sym_raw);
            let cur = self.eval(place, env)?;
            let delta = if let Some(de) = delta_expr {
                self.eval(de, env)?
            } else {
                Value::from_fixnum(1)
            };
            let next = self.add_or_sub_numbers(cur, delta, sign, env)?;
            self.set_symbol_var(sym, next, env)?;
            return Ok(next);
        }
        self.eval_setf_expansion_write(place, env, |vm, sub_env, reader| {
            let cur = vm.eval(reader, sub_env)?;
            let delta = if let Some(de) = delta_expr {
                vm.eval(de, sub_env)?
            } else {
                Value::from_fixnum(1)
            };
            let next = vm.add_or_sub_numbers(cur, delta, sign, sub_env)?;
            Ok(vec![next])
        })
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
        if let Some(sym_raw) = place.as_symbol_raw()
            && env.lookup_symbol_macro(SymbolId(sym_raw)).is_none()
        {
            let cur_list = self.eval(place, env)?;
            let new_list = self.heap.cons(item, cur_list);
            self.set_symbol_var(SymbolId(sym_raw), new_list, env)?;
            return Ok(new_list);
        }
        self.eval_setf_expansion_write(place, env, |vm, sub_env, reader| {
            let cur_list = vm.eval(reader, sub_env)?;
            Ok(vec![vm.heap.cons(item, cur_list)])
        })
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
        let place = *args
            .first()
            .ok_or_else(|| self.make_error("PROGRAM-ERROR", "POP requires a place", form))?;
        if let Some(sym_raw) = place.as_symbol_raw()
            && env.lookup_symbol_macro(SymbolId(sym_raw)).is_none()
        {
            let cur_list = self.eval(place, env)?;
            let first = self.heap.car(cur_list).unwrap_or(Value::NIL);
            let rest = self.heap.cdr(cur_list).unwrap_or(Value::NIL);
            self.set_symbol_var(SymbolId(sym_raw), rest, env)?;
            return Ok(first);
        }
        let mut popped = Value::NIL;
        let _ = self.eval_setf_expansion_write(place, env, |vm, sub_env, reader| {
            let cur_list = vm.eval(reader, sub_env)?;
            popped = vm.heap.car(cur_list).unwrap_or(Value::NIL);
            let rest = vm.heap.cdr(cur_list).unwrap_or(Value::NIL);
            Ok(vec![rest])
        })?;
        Ok(popped)
    }

    fn eval_psetf(
        &mut self,
        tail: Value,
        env: &mut LexicalEnv,
        form: Value,
    ) -> Result<Value, ControlSignal> {
        let args = self
            .heap
            .list_to_vec(tail)
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
        if !args.len().is_multiple_of(2) {
            return Err(self.make_error("PROGRAM-ERROR", "PSETF requires place/value pairs", form));
        }
        struct PendingWrite {
            sub_env: LexicalEnv,
            store_vars: Vec<Value>,
            writer: Value,
            new_vals: Vec<Value>,
        }
        let mut writes = Vec::new();
        for pair in args.as_chunks::<2>().0 {
            let (dummies, vals, store_vars, writer, _reader) =
                self.get_setf_expansion_parts(pair[0], env)?;
            let mut sub_env = env.clone();
            for (&d, &v_form) in dummies.iter().zip(&vals) {
                let d_sym = SymbolId(d.as_symbol_raw().unwrap_or(0));
                let val = self.eval(v_form, &mut sub_env)?;
                sub_env.bind_var(d_sym, val);
            }
            let primary = self.eval(pair[1], &mut sub_env)?;
            let new_vals = if self.multiple_values.is_empty() {
                vec![primary]
            } else {
                std::mem::take(&mut self.multiple_values)
            };
            writes.push(PendingWrite {
                sub_env,
                store_vars,
                writer,
                new_vals,
            });
        }
        for mut w in writes {
            for (idx, &s) in w.store_vars.iter().enumerate() {
                let s_sym = SymbolId(s.as_symbol_raw().unwrap_or(0));
                let v = w.new_vals.get(idx).copied().unwrap_or(Value::NIL);
                w.sub_env.bind_var(s_sym, v);
            }
            let _ = self.eval(w.writer, &mut w.sub_env)?;
        }
        Ok(Value::NIL)
    }

    fn eval_rotatef(
        &mut self,
        tail: Value,
        env: &mut LexicalEnv,
        form: Value,
    ) -> Result<Value, ControlSignal> {
        let places = self
            .heap
            .list_to_vec(tail)
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
        if places.len() >= 2 {
            let mut prepared = Vec::with_capacity(places.len());
            for &p in &places {
                let (dummies, vals, store_vars, writer, reader) =
                    self.get_setf_expansion_parts(p, env)?;
                let mut sub_env = env.clone();
                for (&d, &v_form) in dummies.iter().zip(&vals) {
                    let d_sym = SymbolId(d.as_symbol_raw().unwrap_or(0));
                    let val = self.eval(v_form, &mut sub_env)?;
                    sub_env.bind_var(d_sym, val);
                }
                prepared.push((sub_env, store_vars, writer, reader));
            }
            let mut read_vals = Vec::with_capacity(prepared.len());
            for (sub_env, _, _, reader) in &mut prepared {
                read_vals.push(self.eval(*reader, sub_env)?);
            }
            let n = prepared.len();
            for (i, (mut sub_env, store_vars, writer, _)) in prepared.into_iter().enumerate() {
                let next_val = read_vals[(i + 1) % n];
                if let Some(&s) = store_vars.first() {
                    sub_env.bind_var(SymbolId(s.as_symbol_raw().unwrap_or(0)), next_val);
                }
                let _ = self.eval(writer, &mut sub_env)?;
            }
        }
        Ok(Value::NIL)
    }

    fn eval_shiftf(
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
                "SHIFTF requires at least 2 arguments",
                form,
            ));
        }
        let n_places = args.len() - 1;
        let mut prepared = Vec::with_capacity(n_places);
        for &p in &args[..n_places] {
            let (dummies, vals, store_vars, writer, reader) =
                self.get_setf_expansion_parts(p, env)?;
            let mut sub_env = env.clone();
            for (&d, &v_form) in dummies.iter().zip(&vals) {
                let d_sym = SymbolId(d.as_symbol_raw().unwrap_or(0));
                let val = self.eval(v_form, &mut sub_env)?;
                sub_env.bind_var(d_sym, val);
            }
            prepared.push((sub_env, store_vars, writer, reader));
        }
        let mut read_vals = Vec::with_capacity(args.len());
        for (sub_env, _, _, reader) in &mut prepared {
            read_vals.push(self.eval(*reader, sub_env)?);
        }
        read_vals.push(self.eval(args[n_places], env)?);
        let first_old = read_vals[0];
        for (i, (mut sub_env, store_vars, writer, _)) in prepared.into_iter().enumerate() {
            if let Some(&s) = store_vars.first() {
                sub_env.bind_var(SymbolId(s.as_symbol_raw().unwrap_or(0)), read_vals[i + 1]);
            }
            let _ = self.eval(writer, &mut sub_env)?;
        }
        Ok(first_old)
    }

    fn eval_define_setf_expander(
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
                "DEFINE-SETF-EXPANDER requires access-fn and lambda-list",
                form,
            ));
        }
        let Some(name_raw) = parts[0].as_symbol_raw() else {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                "DEFINE-SETF-EXPANDER name must be a symbol",
                form,
            ));
        };
        let sym = SymbolId(name_raw);
        let lambda_tail = self.heap.cdr(tail).unwrap_or(Value::NIL);
        let expander_fn = self.make_macro_closure(Some(sym), lambda_tail, env)?;
        self.setf_expanders.insert(sym, expander_fn);
        Ok(parts[0])
    }

    fn eval_defsetf(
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
                "DEFSETF requires access-fn and update-fn or lambda-list",
                form,
            ));
        }
        let Some(name_raw) = parts[0].as_symbol_raw() else {
            return Err(self.make_error("PROGRAM-ERROR", "DEFSETF name must be a symbol", form));
        };
        let sym = SymbolId(name_raw);
        if parts[1].as_symbol_raw().is_some() {
            let expander = self.alloc_native_closure(NativeClosure::ShortDefsetf {
                update_fn: parts[1],
            });
            self.setf_expanders.insert(sym, expander);
            return Ok(parts[0]);
        }
        if parts.len() >= 3 {
            let store_list = self
                .heap
                .list_to_vec(parts[2])
                .map_err(|m| self.make_error("PROGRAM-ERROR", &m, parts[2]))?;
            let store_syms: Vec<SymbolId> = store_list
                .iter()
                .filter_map(|v| v.as_symbol_raw().map(SymbolId))
                .collect();
            let mut body_slice = &parts[3..];
            if body_slice.len() > 1 && self.heap.get_str(body_slice[0]).is_some() {
                body_slice = &body_slice[1..];
            }
            let params =
                Rc::new(self.parse_lambda_list_with_default(parts[1], false, Value::NIL)?);
            let expander = self.alloc_native_closure(NativeClosure::LongDefsetf {
                op_sym: sym,
                params,
                store_syms,
                body: Rc::from(body_slice),
                env: env.clone(),
            });
            self.setf_expanders.insert(sym, expander);
            return Ok(parts[0]);
        }
        Err(self.make_error("PROGRAM-ERROR", "Invalid DEFSETF syntax", form))
    }

    fn eval_define_modify_macro(
        &mut self,
        tail: Value,
        form: Value,
    ) -> Result<Value, ControlSignal> {
        let parts = self
            .heap
            .list_to_vec(tail)
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
        if parts.len() < 3 {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                "DEFINE-MODIFY-MACRO requires name, lambda-list, and function",
                form,
            ));
        }
        let Some(name_raw) = parts[0].as_symbol_raw() else {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                "DEFINE-MODIFY-MACRO name must be a symbol",
                form,
            ));
        };
        let Some(fn_raw) = parts[2].as_symbol_raw() else {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                "DEFINE-MODIFY-MACRO function must be a symbol",
                form,
            ));
        };
        let params = Rc::new(self.parse_lambda_list_with_default(parts[1], false, Value::NIL)?);
        let macro_val = self.alloc_native_closure(NativeClosure::ModifyMacro {
            fn_sym: SymbolId(fn_raw),
            params,
        });
        let entry = self.heap.symbols.get_mut(SymbolId(name_raw));
        entry.function = macro_val;
        entry.is_macro = true;
        Ok(parts[0])
    }

    fn expand_modify_macro(
        &mut self,
        fn_sym: SymbolId,
        params: &LambdaList,
        arg_datum: Value,
        whole_form: Value,
        caller_env: &mut LexicalEnv,
    ) -> Result<Value, ControlSignal> {
        let Some(c0) = arg_datum.as_cons() else {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                "Modify macro requires at least a place argument",
                whole_form,
            ));
        };
        let place = self.heap.conses.car(c0);
        let macro_args = self.heap.conses.cdr(c0);

        let mut call_env = LexicalEnv::new();
        let mut dynamic_restores = Vec::new();
        self.bind_destructuring_value(
            params,
            macro_args,
            None,
            &mut call_env,
            &mut dynamic_restores,
            whole_form,
        )?;

        let mut extra_arg_forms = Vec::new();
        for pat in &params.required {
            if let ParamPattern::Symbol(s) = pat {
                let v = call_env
                    .lookup_var(*s)
                    .unwrap_or_else(|| self.heap.symbols.get(*s).value);
                extra_arg_forms.push(v);
            }
        }
        for opt in &params.optional {
            if let ParamPattern::Symbol(s) = &opt.pattern {
                let v = call_env
                    .lookup_var(*s)
                    .unwrap_or_else(|| self.heap.symbols.get(*s).value);
                extra_arg_forms.push(v);
            }
        }
        if let Some(ParamPattern::Symbol(s)) = &params.rest {
            let rest_list = call_env
                .lookup_var(*s)
                .unwrap_or_else(|| self.heap.symbols.get(*s).value);
            let rest_vec = self
                .heap
                .list_to_vec(rest_list)
                .map_err(|m| self.make_error("PROGRAM-ERROR", &m, whole_form))?;
            extra_arg_forms.extend(rest_vec);
        }
        for (sym, old_val) in dynamic_restores.into_iter().rev() {
            self.heap.symbols.get_mut(sym).value = old_val;
        }

        let (dummies, vals, store_vars, writer, reader) =
            self.get_setf_expansion_parts(place, caller_env)?;

        let mut fn_call_args = Vec::with_capacity(2 + extra_arg_forms.len());
        fn_call_args.push(Value::from_symbol_raw(fn_sym.0));
        fn_call_args.push(reader);
        fn_call_args.extend(extra_arg_forms);
        let new_val_expr = self.heap.list(&fn_call_args);

        let let_star_sym = self.heap.symbols.intern_cl("LET*");
        let mut bindings = Vec::with_capacity(dummies.len() + 1);
        for (&d, &v) in dummies.iter().zip(&vals) {
            bindings.push(self.heap.list(&[d, v]));
        }
        if store_vars.len() == 1 {
            bindings.push(self.heap.list(&[store_vars[0], new_val_expr]));
            let bindings_list = self.heap.list(&bindings);
            Ok(self.heap.list(&[let_star_sym, bindings_list, writer]))
        } else {
            let mvb_sym = self.heap.symbols.intern_cl("MULTIPLE-VALUE-BIND");
            let store_list = self.heap.list(&store_vars);
            let mvb_form = self.heap.list(&[mvb_sym, store_list, new_val_expr, writer]);
            let bindings_list = self.heap.list(&bindings);
            Ok(self.heap.list(&[let_star_sym, bindings_list, mvb_form]))
        }
    }

    fn eval_define_compiler_macro(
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
                "DEFINE-COMPILER-MACRO requires name and lambda-list",
                form,
            ));
        }
        let Some((is_setf, base_sym)) = self.parse_fn_specifier(parts[0]) else {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                "DEFINE-COMPILER-MACRO name must be a symbol or (SETF symbol)",
                form,
            ));
        };
        let lambda_tail = self.heap.cdr(tail).unwrap_or(Value::NIL);
        let inner = self.make_macro_closure(Some(base_sym), lambda_tail, env)?;
        let wrapper = self.alloc_native_closure(NativeClosure::CompilerMacro { inner });
        self.compiler_macros.insert((is_setf, base_sym), wrapper);
        Ok(parts[0])
    }

    fn eval_define_constant(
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
                "DEFINE-CONSTANT requires name and initial-value",
                form,
            ));
        }
        let Some(sym_raw) = parts[0].as_symbol_raw() else {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                "DEFINE-CONSTANT target must be a symbol",
                form,
            ));
        };
        let sym = SymbolId(sym_raw);
        let mut test_expr = None;
        for pair in parts[2..].as_chunks::<2>().0 {
            let kw = self.designator_str(pair[0]);
            if kw == "TEST" {
                test_expr = Some(pair[1]);
            }
        }
        let new_val = self.eval(parts[1], env)?;
        let cur_val = self.heap.symbols.get(sym).value;
        if cur_val != Value::UNBOUND {
            let test_fn = if let Some(te) = test_expr {
                self.eval(te, env)?
            } else {
                self.heap.symbols.intern_cl("EQL")
            };
            let equiv = self.apply_function(test_fn, &[cur_val, new_val], env)?;
            if equiv.is_nil() {
                return Err(self.make_error(
                    "PROGRAM-ERROR",
                    &format!(
                        "Constant {} redefined with non-equivalent value",
                        self.heap.symbols.name(sym)
                    ),
                    form,
                ));
            }
            let entry = self.heap.symbols.get_mut(sym);
            entry.is_constant = true;
            entry.is_special = true;
            return Ok(parts[0]);
        }
        let entry = self.heap.symbols.get_mut(sym);
        entry.value = new_val;
        entry.is_constant = true;
        entry.is_special = true;
        Ok(parts[0])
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
        if a == b {
            return true;
        }
        if let (Some(fa), Some(fb)) = (a.as_f32(), b.as_f32()) {
            return fa == fb;
        }
        if let (Some((k1, _)), Some((k2, _))) = (a.as_heap_number(), b.as_heap_number())
            && k1 == k2
        {
            match k1 {
                0 => {
                    return self.heap.get_f64(a) == self.heap.get_f64(b);
                }
                1 => return self.heap.get_bigint(a) == self.heap.get_bigint(b),
                2 => {
                    if let (Some((n1, d1)), Some((n2, d2))) =
                        (self.heap.get_ratio_big(a), self.heap.get_ratio_big(b))
                    {
                        return n1 == n2 && d1 == d2;
                    }
                }
                3 => {
                    if let (Some((r1, i1)), Some((r2, i2))) =
                        (self.heap.get_complex(a), self.heap.get_complex(b))
                    {
                        return self.values_eql(r1, r2) && self.values_eql(i1, i2);
                    }
                }
                _ => {}
            }
        }
        false
    }

    /// Zero-allocation fast 2-argument `ASSOC` using `EQL` comparison.
    pub(crate) fn assoc_fast(&self, key: Value, alist: Value) -> Result<Value, ControlSignal> {
        let mut cur = alist;
        while let Some(cid) = cur.as_cons() {
            let entry = self.heap.conses.car(cid);
            if !entry.is_nil() {
                let Some(ecid) = entry.as_cons() else {
                    return Err(self.make_error(
                        "TYPE-ERROR",
                        "Expected CONS or NIL in alist",
                        entry,
                    ));
                };
                let car = self.heap.conses.car(ecid);
                if self.values_eql(car, key) {
                    return Ok(entry);
                }
            }
            cur = self.heap.conses.cdr(cid);
        }
        if !cur.is_nil() {
            return Err(self.make_error("TYPE-ERROR", "Expected proper list in ASSOC", cur));
        }
        Ok(Value::NIL)
    }

    /// Zero-allocation fast `LOGBITP` with fixnum fast path and bigint fallback.
    pub(crate) fn logbitp_fast(
        &self,
        idx_val: Value,
        int_val: Value,
    ) -> Result<Value, ControlSignal> {
        if let (Some(idx), Some(n)) = (idx_val.as_fixnum(), int_val.as_fixnum()) {
            if idx < 0 {
                return Err(self.make_error("TYPE-ERROR", "LOGBITP index must be >= 0", idx_val));
            }
            let bit = if idx >= 64 {
                n < 0
            } else {
                ((n >> idx) & 1) != 0
            };
            return Ok(if bit { Value::T } else { Value::NIL });
        }
        let idx = self.heap.get_int(idx_val).ok_or_else(|| {
            self.make_error("TYPE-ERROR", "LOGBITP index must be an INTEGER", idx_val)
        })?;
        if idx < 0 {
            return Err(self.make_error("TYPE-ERROR", "LOGBITP index must be >= 0", idx_val));
        }
        let n = self.heap.get_bigint(int_val).ok_or_else(|| {
            self.make_error("TYPE-ERROR", "LOGBITP target must be an INTEGER", int_val)
        })?;
        let bit = u32::try_from(idx).map_or_else(|_| n.is_negative(), |b| n.test_bit(b));
        Ok(if bit { Value::T } else { Value::NIL })
    }

    fn eval_deftype(
        &mut self,
        tail: Value,
        _env: &mut LexicalEnv,
        form: Value,
    ) -> Result<Value, ControlSignal> {
        let parts = self
            .heap
            .list_to_vec(tail)
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
        if parts.len() < 2 {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                "DEFTYPE requires name and lambda-list",
                form,
            ));
        }
        let Some(name_raw) = parts[0].as_symbol_raw() else {
            return Err(self.make_error("PROGRAM-ERROR", "DEFTYPE name must be a symbol", form));
        };
        let name_sym = SymbolId(name_raw);
        let quote_sym = self.heap.symbols.intern_cl("QUOTE");
        let star_sym = self.heap.symbols.intern_cl("*");
        let quote_star = self.heap.list(&[quote_sym, star_sym]);
        let lambda_tail = self.heap.cdr(tail).unwrap_or(Value::NIL);
        let closure_val = self.make_closure_with_opts(
            Some(name_sym),
            lambda_tail,
            &LexicalEnv::new(),
            true,
            quote_star,
        )?;
        self.deftypes.insert(name_sym, closure_val);
        Ok(parts[0])
    }

    fn values_equal(&self, a: Value, b: Value) -> bool {
        if self.values_eql(a, b) {
            return true;
        }
        if let (Some(ca), Some(cb)) = (a.as_cons(), b.as_cons()) {
            return self.values_equal(self.heap.conses.car(ca), self.heap.conses.car(cb))
                && self.values_equal(self.heap.conses.cdr(ca), self.heap.conses.cdr(cb));
        }
        if self.is_real_str(a)
            && self.is_real_str(b)
            && let (Some(sa), Some(sb)) = (self.heap.get_str(a), self.heap.get_str(b))
        {
            return sa == sb;
        }
        if let (Some((5, idx_a)), Some((5, idx_b))) = (a.as_vector(), b.as_vector()) {
            let len_a = self.heap.vector_active_len(a).unwrap_or(0);
            let len_b = self.heap.vector_active_len(b).unwrap_or(0);
            if len_a != len_b {
                return false;
            }
            if let (Some(SpecializedVector::U8(va)), Some(SpecializedVector::U8(vb))) = (
                self.heap.vectors.get(idx_a as usize),
                self.heap.vectors.get(idx_b as usize),
            ) {
                return va.get(..len_a) == vb.get(..len_b);
            }
        }
        if let (Some((ca, ia)), Some((cb, ib))) =
            (self.instance_class_and_idx(a), self.instance_class_and_idx(b))
            && ca == cb
            && (ca == self.pathname_cid || ca == self.logical_pathname_cid)
            && let (Some(sa), Some(sb)) = (
                self.heap.instances.get(ia as usize),
                self.heap.instances.get(ib as usize),
            )
        {
            return sa.len() == sb.len()
                && sa
                    .iter()
                    .zip(sb.iter())
                    .all(|(&va, &vb)| self.values_equal(va, vb));
        }
        false
    }

    fn expand_type_spec(&mut self, mut spec: Value) -> Result<Value, ControlSignal> {
        if self.deftypes.is_empty() {
            return Ok(spec);
        }
        let mut env = LexicalEnv::new();
        for _ in 0..32 {
            if let Some(s) = spec.as_symbol_raw() {
                let sym = SymbolId(s);
                if let Some(&expander) = self.deftypes.get(&sym) {
                    let whole = self.heap.list(&[spec]);
                    spec = self.invoke_macro_expander(expander, whole, Value::NIL, &mut env)?;
                    continue;
                }
            } else if let Some(cid) = spec.as_cons()
                && let Some(h) = self.heap.conses.car(cid).as_symbol_raw()
            {
                let sym = SymbolId(h);
                if let Some(&expander) = self.deftypes.get(&sym) {
                    let tail = self.heap.conses.cdr(cid);
                    spec = self.invoke_macro_expander(expander, spec, tail, &mut env)?;
                    continue;
                }
            }
            break;
        }
        Ok(spec)
    }

    fn is_wildcard_type(&self, v: Value) -> bool {
        v.as_symbol_raw()
            .is_some_and(|s| self.heap.symbols.name(SymbolId(s)) == "*")
    }

    fn parse_int_bound(&self, bound: Value, is_lower: bool) -> Result<Option<BigInt>, ()> {
        if self.is_wildcard_type(bound) {
            return Ok(None);
        }
        if let Some(n) = self.heap.get_bigint(bound) {
            return Ok(Some(n));
        }
        if let Some(cid) = bound.as_cons()
            && self.heap.conses.cdr(cid).is_nil()
            && let Some(n) = self.heap.get_bigint(self.heap.conses.car(cid))
        {
            let one = BigInt::one();
            return Ok(Some(if is_lower { n.add(&one) } else { n.sub(&one) }));
        }
        Err(())
    }

    fn parse_int_interval(
        &self,
        head_name: &str,
        args: &[Value],
    ) -> Option<(Option<BigInt>, Option<BigInt>)> {
        match head_name {
            "INTEGER" => {
                let lo = match args.first() {
                    None => None,
                    Some(&v) => self.parse_int_bound(v, true).ok()?,
                };
                let hi = match args.get(1) {
                    None => None,
                    Some(&v) => self.parse_int_bound(v, false).ok()?,
                };
                Some((lo, hi))
            }
            "FIXNUM" => Some((
                Some(BigInt::from_i128(-(1_i128 << 55))),
                Some(BigInt::from_i128((1_i128 << 55) - 1)),
            )),
            "BIT" => Some((Some(BigInt::zero()), Some(BigInt::one()))),
            "MOD" => {
                let n = self.heap.get_bigint(*args.first()?)?;
                Some((Some(BigInt::zero()), Some(n.sub(&BigInt::one()))))
            }
            "UNSIGNED-BYTE" => {
                let Some(&bits_v) = args.first() else {
                    return Some((Some(BigInt::zero()), None));
                };
                if self.is_wildcard_type(bits_v) {
                    return Some((Some(BigInt::zero()), None));
                }
                let bits = u32::try_from(self.heap.get_int(bits_v)?).ok()?;
                let hi = BigInt::one().shl_bits(bits).sub(&BigInt::one());
                Some((Some(BigInt::zero()), Some(hi)))
            }
            "SIGNED-BYTE" => {
                let Some(&bits_v) = args.first() else {
                    return Some((None, None));
                };
                if self.is_wildcard_type(bits_v) {
                    return Some((None, None));
                }
                let bits = u32::try_from(self.heap.get_int(bits_v)?).ok()?;
                if bits == 0 {
                    return None;
                }
                let half = BigInt::one().shl_bits(bits - 1);
                Some((Some(half.neg()), Some(half.sub(&BigInt::one()))))
            }
            _ => None,
        }
    }

    fn check_f64_bounds(&self, val: f64, args: &[Value]) -> bool {
        let check_one = |bound_v: Value, is_lower: bool| -> bool {
            if self.is_wildcard_type(bound_v) {
                return true;
            }
            if let Some(lim) = self.heap.get_f64(bound_v) {
                return if is_lower { val >= lim } else { val <= lim };
            }
            if let Some(cid) = bound_v.as_cons()
                && self.heap.conses.cdr(cid).is_nil()
                && let Some(lim) = self.heap.get_f64(self.heap.conses.car(cid))
            {
                return if is_lower { val > lim } else { val < lim };
            }
            false
        };
        let lo_ok = args.first().is_none_or(|&b| check_one(b, true));
        let hi_ok = args.get(1).is_none_or(|&b| check_one(b, false));
        lo_ok && hi_ok
    }

    #[inline]
    pub(crate) fn is_readtable_val(&self, val: Value) -> bool {
        if let Some((0, idx)) = val.as_vector()
            && let Some(SpecializedVector::General(v)) = self.heap.vectors.get(idx as usize)
            && let Some(first) = v.first()
            && let Some(sr) = first.as_symbol_raw()
        {
            self.heap.symbols.name(SymbolId(sr)) == "RUCL-READTABLE"
        } else {
            false
        }
    }

    #[inline]
    pub(crate) fn is_real_str(&self, val: Value) -> bool {
        if !self.heap.is_str(val) {
            return false;
        }
        if let Some((1, idx)) = val.as_vector()
            && (self.string_stream_modes.contains_key(&idx)
                || self.file_streams.contains_key(&idx))
        {
            return false;
        }
        true
    }

    #[inline]
    fn is_vector_or_str(&self, val: Value) -> bool {
        if self.is_stream_value(val) || self.is_readtable_val(val) {
            return false;
        }
        (val.as_vector().is_some() && self.heap.hash_table_id(val).is_none())
            || self.is_real_str(val)
    }

    pub(crate) fn check_typep(
        &mut self,
        val: Value,
        raw_spec: Value,
    ) -> Result<bool, ControlSignal> {
        let spec = self.expand_type_spec(raw_spec)?;
        if spec.as_symbol_raw().is_none()
            && let Some(expected_cid) = self.resolve_class_id(spec)
        {
            let obj_cid = self
                .instance_class_and_idx(val)
                .map(|(cid, _)| cid)
                .or_else(|| self.builtin_class_id(val));
            return Ok(obj_cid
                .is_some_and(|inst_cid| self.classes[inst_cid.0 as usize].cpl.contains(&expected_cid)));
        }
        if let Some(ty_raw) = spec.as_symbol_raw() {
            let ty_sym = SymbolId(ty_raw);
            let ty_name = self.heap.symbols.name(ty_sym);
            return Ok(match ty_name {
                "T" => true,
                "NIL" => false,
                "NULL" => val.is_nil(),
                "ATOM" => !val.is_cons(),
                "CONS" => val.is_cons(),
                "LIST" => val.is_list(),
                "SEQUENCE" => val.is_list() || self.is_vector_or_str(val),
                "INTEGER" | "SIGNED-BYTE" => self.heap.is_integer(val),
                "FIXNUM" => val.is_fixnum(),
                "BIGNUM" => self.heap.is_integer(val) && !val.is_fixnum(),
                "BIT" => val == Value::from_fixnum(0) || val == Value::from_fixnum(1),
                "UNSIGNED-BYTE" => self.heap.get_bigint(val).is_some_and(|n| !n.is_negative()),
                "RATIO" => self.heap.is_rational(val) && !self.heap.is_integer(val),
                "RATIONAL" => self.heap.is_rational(val),
                "FLOAT" => self.heap.get_f64(val).is_some(),
                "SINGLE-FLOAT" | "SHORT-FLOAT" => val.as_f32().is_some(),
                "DOUBLE-FLOAT" | "LONG-FLOAT" => self.heap.get_double_f64(val).is_some(),
                "REAL" => self.heap.is_rational(val) || self.heap.get_f64(val).is_some(),
                "COMPLEX" => self.heap.get_complex(val).is_some(),
                "NUMBER" => {
                    self.heap.is_rational(val)
                        || self.heap.get_f64(val).is_some()
                        || self.heap.get_complex(val).is_some()
                }
                "CHARACTER" | "BASE-CHAR" | "STANDARD-CHAR" | "EXTENDED-CHAR" => {
                    val.as_char().is_some()
                }
                "SYMBOL" => val.is_symbol(),
                "KEYWORD" => val
                    .as_symbol_raw()
                    .is_some_and(|s| self.heap.symbols.is_keyword(SymbolId(s))),
                "BOOLEAN" => val.is_nil() || val == Value::T,
                "STRING" | "BASE-STRING" => {
                    self.is_real_str(val)
                        && self.heap.vector_dimensions(val).is_none_or(|d| d.len() == 1)
                }
                "SIMPLE-STRING" | "SIMPLE-BASE-STRING" => {
                    self.is_real_str(val)
                        && self.heap.vector_dimensions(val).is_none_or(|d| d.len() == 1)
                        && self.heap.vector_fill_pointer(val).is_none()
                        && !self.heap.vector_adjustable(val)
                }
                "BIT-VECTOR" => {
                    val.as_vector().is_some_and(|(sub, _)| sub == 5)
                        && self.heap.vector_dimensions(val).is_none_or(|d| d.len() == 1)
                }
                "SIMPLE-BIT-VECTOR" => val.as_vector().is_some_and(|(sub, _)| {
                    sub == 5
                        && self.heap.vector_dimensions(val).is_none_or(|d| d.len() == 1)
                        && self.heap.vector_fill_pointer(val).is_none()
                        && !self.heap.vector_adjustable(val)
                }),
                "VECTOR" => {
                    self.is_vector_or_str(val)
                        && self.heap.vector_dimensions(val).is_none_or(|d| d.len() == 1)
                }
                "SIMPLE-VECTOR" => {
                    val.as_vector().is_some_and(|(sub, _)| sub == 0)
                        && !self.is_stream_value(val)
                        && !self.is_readtable_val(val)
                        && self.heap.hash_table_id(val).is_none()
                        && self.heap.vector_dimensions(val).is_none_or(|d| d.len() == 1)
                        && self.heap.vector_fill_pointer(val).is_none()
                        && !self.heap.vector_adjustable(val)
                }
                "ARRAY" => self.is_vector_or_str(val),
                "SIMPLE-ARRAY" => {
                    self.is_vector_or_str(val)
                        && self.heap.vector_fill_pointer(val).is_none()
                        && !self.heap.vector_adjustable(val)
                }
                "HASH-TABLE" => self.heap.hash_table_id(val).is_some(),
                "READTABLE" => self.is_readtable_val(val),
                "STREAM" => self.is_stream_value(val),
                "FILE-STREAM" => val
                    .as_vector()
                    .is_some_and(|(sub, idx)| sub == 1 && self.file_streams.contains_key(&idx)),
                "STRING-STREAM" => val.as_vector().is_some_and(|(sub, idx)| {
                    sub == 1
                        && self.string_stream_modes.contains_key(&idx)
                        && !self.file_streams.contains_key(&idx)
                }),
                "BROADCAST-STREAM" => self.stream_compound_kind(val) == Some("BROADCAST"),
                "CONCATENATED-STREAM" => self.stream_compound_kind(val) == Some("CONCATENATED"),
                "TWO-WAY-STREAM" => self.stream_compound_kind(val) == Some("TWO-WAY"),
                "ECHO-STREAM" => self.stream_compound_kind(val) == Some("ECHO"),
                "SYNONYM-STREAM" => self.stream_compound_kind(val) == Some("SYNONYM"),
                "FUNCTION" => val.tag() == Tag::Function,
                "GENERIC-FUNCTION" | "STANDARD-GENERIC-FUNCTION" => {
                    val.as_function().is_some_and(|(k, _)| k == 3)
                }
                "COMPILED-FUNCTION" => match val.as_function() {
                    Some((1 | 2 | 4, _)) => true,
                    Some((0, c_idx)) => self.closures[c_idx as usize].compiled_bc.is_some(),
                    _ => false,
                },
                _ => {
                    let obj_cid = self
                        .instance_class_and_idx(val)
                        .map(|(cid, _)| cid)
                        .or_else(|| self.builtin_class_id(val));
                    if let Some(inst_cid) = obj_cid
                        && let Some(&expected_cid) = self.class_by_name.get(&ty_sym)
                    {
                        self.classes[inst_cid.0 as usize]
                            .cpl
                            .contains(&expected_cid)
                    } else {
                        false
                    }
                }
            });
        }

        let Ok(parts) = self.heap.list_to_vec(spec) else {
            return Ok(false);
        };
        let Some(head_raw) = parts.first().and_then(|v| v.as_symbol_raw()) else {
            return Ok(false);
        };
        let head_name = self.heap.symbols.name(SymbolId(head_raw)).to_string();
        let args = &parts[1..];
        match head_name.as_str() {
            "OR" => {
                for &sub in args {
                    if self.check_typep(val, sub)? {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            "AND" => {
                for &sub in args {
                    if !self.check_typep(val, sub)? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            "NOT" => {
                let Some(&inner) = args.first() else {
                    return Err(self.make_error(
                        "PROGRAM-ERROR",
                        "NOT type specifier requires 1 argument",
                        spec,
                    ));
                };
                Ok(!self.check_typep(val, inner)?)
            }
            "EQL" => Ok(args.first().is_some_and(|&x| self.values_eql(val, x))),
            "MEMBER" => Ok(args.iter().any(|&x| self.values_eql(val, x))),
            "SATISFIES" => {
                let Some(pred_raw) = args.first().and_then(|v| v.as_symbol_raw()) else {
                    return Err(self.make_error(
                        "PROGRAM-ERROR",
                        "SATISFIES requires predicate symbol",
                        spec,
                    ));
                };
                let pred_fn = self.heap.symbols.get(SymbolId(pred_raw)).function;
                if pred_fn == Value::UNBOUND {
                    return Err(self.make_error(
                        "UNDEFINED-FUNCTION",
                        "Undefined SATISFIES predicate",
                        spec,
                    ));
                }
                let mut env = LexicalEnv::new();
                let res = self.apply_function(pred_fn, &[val], &mut env)?;
                Ok(!res.is_nil())
            }
            "INTEGER" | "MOD" | "UNSIGNED-BYTE" | "SIGNED-BYTE" => {
                let Some(n) = self.heap.get_bigint(val) else {
                    return Ok(false);
                };
                let Some((lo, hi)) = self.parse_int_interval(&head_name, args) else {
                    return Ok(false);
                };
                Ok(lo.is_none_or(|l| n >= l) && hi.is_none_or(|h| n <= h))
            }
            "RATIONAL" => Ok(self.heap.is_rational(val)
                && self
                    .heap
                    .get_real_f64(val)
                    .is_some_and(|f| self.check_f64_bounds(f, args))),
            "REAL" => Ok(
                (self.heap.is_rational(val) || self.heap.get_f64(val).is_some())
                    && self
                        .heap
                        .get_real_f64(val)
                        .is_some_and(|f| self.check_f64_bounds(f, args)),
            ),
            "FLOAT" => Ok(self
                .heap
                .get_f64(val)
                .is_some_and(|f| self.check_f64_bounds(f, args))),
            "SINGLE-FLOAT" | "SHORT-FLOAT" => Ok(val
                .as_f32()
                .is_some_and(|f| self.check_f64_bounds(f as f64, args))),
            "DOUBLE-FLOAT" | "LONG-FLOAT" => Ok(self
                .heap
                .get_double_f64(val)
                .is_some_and(|f| self.check_f64_bounds(f, args))),
            "CONS" => {
                let Some(cid) = val.as_cons() else {
                    return Ok(false);
                };
                if let Some(&ct) = args.first()
                    && !self.is_wildcard_type(ct)
                    && !self.check_typep(self.heap.conses.car(cid), ct)?
                {
                    return Ok(false);
                }
                if let Some(&dt) = args.get(1)
                    && !self.is_wildcard_type(dt)
                    && !self.check_typep(self.heap.conses.cdr(cid), dt)?
                {
                    return Ok(false);
                }
                Ok(true)
            }
            "STRING" | "SIMPLE-STRING" | "BASE-STRING" | "SIMPLE-BASE-STRING" => {
                if !self.is_real_str(val) {
                    return Ok(false);
                }
                let Some(s) = self.heap.get_str(val) else {
                    return Ok(false);
                };
                if let Some(&len_v) = args.first()
                    && !self.is_wildcard_type(len_v)
                {
                    return Ok(self.heap.get_int(len_v) == Some(s.chars().count() as i128));
                }
                Ok(true)
            }
            "VECTOR" | "SIMPLE-VECTOR" | "ARRAY" | "SIMPLE-ARRAY" => {
                if !self.is_vector_or_str(val) {
                    return Ok(false);
                }
                let is_simple = val.tag() == Tag::ShortStr
                    || (self.heap.vector_fill_pointer(val).is_none()
                        && !self.heap.vector_adjustable(val)
                        && val.as_vector().is_none_or(|(_, idx)| {
                            self.heap
                                .vector_meta
                                .get(&idx)
                                .is_none_or(|m| m.displaced_to.is_none())
                        }));
                if (head_name == "SIMPLE-VECTOR" || head_name == "SIMPLE-ARRAY") && !is_simple {
                    return Ok(false);
                }
                let Some(actual_len_usize) = self.heap.vector_total_size(val) else {
                    return Ok(false);
                };
                let actual_len = actual_len_usize as i128;
                let actual_dims: Vec<usize> = self
                    .heap
                    .vector_dimensions(val)
                    .map_or_else(|| vec![actual_len_usize], <[usize]>::to_vec);
                if head_name == "SIMPLE-VECTOR" {
                    if actual_dims.len() != 1 || val.as_vector().is_none_or(|(sub, _)| sub != 0) {
                        return Ok(false);
                    }
                    if let Some(&len_v) = args.first()
                        && !self.is_wildcard_type(len_v)
                    {
                        return Ok(self.heap.get_int(len_v) == Some(actual_len));
                    }
                    return Ok(true);
                }
                if let Some(&et) = args.first()
                    && !self.is_wildcard_type(et)
                {
                    if et.is_nil() {
                        return Ok(false);
                    }
                    if let Some(es) = et.as_symbol_raw() {
                        let ename = self.heap.symbols.name(SymbolId(es));
                        if matches!(ename, "CHARACTER" | "BASE-CHAR" | "STANDARD-CHAR")
                            && self.heap.get_str(val).is_none()
                        {
                            return Ok(false);
                        }
                        if ename == "DOUBLE-FLOAT"
                            && val.as_vector().is_none_or(|(sub, _)| sub != 2)
                        {
                            return Ok(false);
                        }
                        if ename == "BIT" && val.as_vector().is_none_or(|(sub, _)| sub != 5) {
                            return Ok(false);
                        }
                    }
                }
                if let Some(&dim_v) = args.get(1)
                    && !self.is_wildcard_type(dim_v)
                {
                    if head_name == "VECTOR" {
                        if actual_dims.len() != 1 {
                            return Ok(false);
                        }
                        if let Some(d) = self.heap.get_int(dim_v) {
                            return Ok(actual_len == d);
                        }
                        return Ok(false);
                    }
                    // ARRAY / SIMPLE-ARRAY: second specifier is NIL (rank 0), an integer rank,
                    // or a list of dimension sizes / wildcards.
                    if dim_v.is_nil() {
                        return Ok(actual_dims.is_empty());
                    }
                    if let Some(rank_int) = self.heap.get_int(dim_v) {
                        return Ok(actual_dims.len() as i128 == rank_int);
                    }
                    if let Ok(spec_dims) = self.heap.list_to_vec(dim_v) {
                        if spec_dims.len() != actual_dims.len() {
                            return Ok(false);
                        }
                        for (&sd, &ad) in spec_dims.iter().zip(actual_dims.iter()) {
                            if !self.is_wildcard_type(sd) && self.heap.get_int(sd) != Some(ad as i128)
                            {
                                return Ok(false);
                            }
                        }
                        return Ok(true);
                    }
                    return Ok(false);
                }
                if head_name == "VECTOR" && actual_dims.len() != 1 {
                    return Ok(false);
                }
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    fn type_spec_int_interval(&self, spec: Value) -> Option<(Option<BigInt>, Option<BigInt>)> {
        if let Some(s) = spec.as_symbol_raw() {
            return self.parse_int_interval(self.heap.symbols.name(SymbolId(s)), &[]);
        }
        if let Ok(parts) = self.heap.list_to_vec(spec)
            && let Some(h) = parts.first().and_then(|v| v.as_symbol_raw())
        {
            return self.parse_int_interval(self.heap.symbols.name(SymbolId(h)), &parts[1..]);
        }
        None
    }

    fn type_spec_head_name(&self, spec: Value) -> Option<&str> {
        if let Some(s) = spec.as_symbol_raw() {
            return Some(self.heap.symbols.name(SymbolId(s)));
        }
        if let Some(cid) = spec.as_cons()
            && let Some(h) = self.heap.conses.car(cid).as_symbol_raw()
        {
            return Some(self.heap.symbols.name(SymbolId(h)));
        }
        None
    }

    fn is_disjoint_from_cons(&self, ty: Value) -> bool {
        self.is_disjoint_from_cons_depth(ty, 0)
    }

    fn is_disjoint_from_cons_depth(&self, ty: Value, depth: usize) -> bool {
        if depth > 16 {
            return false;
        }
        if ty.is_nil() {
            return true;
        }
        if let Some(s) = ty.as_symbol_raw() {
            let sym = SymbolId(s);
            let name = self.heap.symbols.name(sym);
            return !matches!(name, "T" | "CONS" | "LIST" | "SEQUENCE");
        }
        let Ok(parts) = self.heap.list_to_vec(ty) else {
            return false;
        };
        let Some(head_raw) = parts.first().and_then(|v| v.as_symbol_raw()) else {
            return false;
        };
        let head = self.heap.symbols.name(SymbolId(head_raw));
        let args = &parts[1..];
        match head {
            "OR" => args
                .iter()
                .all(|&sub| self.is_disjoint_from_cons_depth(sub, depth + 1)),
            "AND" => args
                .iter()
                .any(|&sub| self.is_disjoint_from_cons_depth(sub, depth + 1)),
            "NOT" => {
                args.first()
                    .and_then(|v| v.as_symbol_raw())
                    .is_some_and(|sr| matches!(self.heap.symbols.name(SymbolId(sr)), "CONS" | "LIST"))
            }
            "EQL" | "MEMBER" => !args.iter().any(|v| v.is_cons()),
            "CONS" => false,
            _ => true,
        }
    }

    fn unwrap_not_type(&self, spec: Value) -> Option<Value> {
        let parts = self.heap.list_to_vec(spec).ok()?;
        if parts.len() == 2
            && parts[0]
                .as_symbol_raw()
                .is_some_and(|sr| self.heap.symbols.name(SymbolId(sr)) == "NOT")
        {
            Some(parts[1])
        } else {
            None
        }
    }

    fn intset_normalize(mut ivs: Vec<(Option<BigInt>, Option<BigInt>)>) -> Vec<(Option<BigInt>, Option<BigInt>)> {
        ivs.retain(|(lo, hi)| match (lo, hi) {
            (Some(l), Some(h)) => l <= h,
            _ => true,
        });
        ivs.sort_by(|(l1, h1), (l2, h2)| {
            let lo_ord = match (l1, l2) {
                (None, None) => std::cmp::Ordering::Equal,
                (None, Some(_)) => std::cmp::Ordering::Less,
                (Some(_), None) => std::cmp::Ordering::Greater,
                (Some(a), Some(b)) => a.cmp(b),
            };
            if lo_ord != std::cmp::Ordering::Equal {
                return lo_ord;
            }
            match (h1, h2) {
                (None, None) => std::cmp::Ordering::Equal,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (Some(_), None) => std::cmp::Ordering::Less,
                (Some(a), Some(b)) => a.cmp(b),
            }
        });
        let mut merged: Vec<(Option<BigInt>, Option<BigInt>)> = Vec::new();
        for (lo, hi) in ivs {
            if let Some(last) = merged.last_mut() {
                let touches = match (&last.1, &lo) {
                    (None, _) | (Some(_), None) => true,
                    (Some(prev_hi), Some(next_lo)) => {
                        &prev_hi.add(&BigInt::one()) >= next_lo
                    }
                };
                if touches {
                    last.1 = match (&last.1, &hi) {
                        (None, _) | (_, None) => None,
                        (Some(a), Some(b)) => Some(if a >= b { a.clone() } else { b.clone() }),
                    };
                    continue;
                }
            }
            merged.push((lo, hi));
        }
        merged
    }

    fn intset_union(
        a: &[(Option<BigInt>, Option<BigInt>)],
        b: &[(Option<BigInt>, Option<BigInt>)],
    ) -> Vec<(Option<BigInt>, Option<BigInt>)> {
        let mut combined = Vec::with_capacity(a.len() + b.len());
        combined.extend_from_slice(a);
        combined.extend_from_slice(b);
        Self::intset_normalize(combined)
    }

    fn intset_intersect(
        a: &[(Option<BigInt>, Option<BigInt>)],
        b: &[(Option<BigInt>, Option<BigInt>)],
    ) -> Vec<(Option<BigInt>, Option<BigInt>)> {
        let mut out = Vec::new();
        for (l1, h1) in a {
            for (l2, h2) in b {
                let lo = match (l1, l2) {
                    (None, x) | (x, None) => x.clone(),
                    (Some(x), Some(y)) => Some(if x >= y { x.clone() } else { y.clone() }),
                };
                let hi = match (h1, h2) {
                    (None, x) | (x, None) => x.clone(),
                    (Some(x), Some(y)) => Some(if x <= y { x.clone() } else { y.clone() }),
                };
                let valid = match (&lo, &hi) {
                    (Some(l), Some(h)) => l <= h,
                    _ => true,
                };
                if valid {
                    out.push((lo, hi));
                }
            }
        }
        Self::intset_normalize(out)
    }

    fn intset_diff(
        a: &[(Option<BigInt>, Option<BigInt>)],
        b: &[(Option<BigInt>, Option<BigInt>)],
    ) -> Vec<(Option<BigInt>, Option<BigInt>)> {
        let mut cur = a.to_vec();
        for (bl, bh) in b {
            let mut next = Vec::new();
            for (al, ah) in cur {
                let disjoint_left = matches!((&ah, bl), (Some(h), Some(l)) if h < l);
                let disjoint_right = matches!((&al, bh), (Some(l), Some(h)) if l > h);
                if disjoint_left || disjoint_right {
                    next.push((al, ah));
                    continue;
                }
                if let Some(l) = bl {
                    let keep_left = match &al {
                        None => true,
                        Some(al_v) => al_v < l,
                    };
                    if keep_left {
                        next.push((al, Some(l.sub(&BigInt::one()))));
                    }
                }
                if let Some(h) = bh {
                    let keep_right = match &ah {
                        None => true,
                        Some(ah_v) => ah_v > h,
                    };
                    if keep_right {
                        next.push((Some(h.add(&BigInt::one())), ah));
                    }
                }
            }
            cur = Self::intset_normalize(next);
        }
        cur
    }

    fn intset_is_subset(
        a: &[(Option<BigInt>, Option<BigInt>)],
        b: &[(Option<BigInt>, Option<BigInt>)],
    ) -> bool {
        Self::intset_diff(a, b).is_empty()
    }

    fn type_spec_to_intset(&mut self, raw: Value, depth: usize) -> Result<Option<IntSet>, ControlSignal> {
        if depth > 16 {
            return Ok(None);
        }
        let spec = self.expand_type_spec(raw)?;
        if spec.is_nil() {
            return Ok(Some(Vec::new()));
        }
        let mnf = BigInt::from_i64(-(1_i64 << 60));
        let mpf = BigInt::from_i64((1_i64 << 60) - 1);
        if let Some(s) = spec.as_symbol_raw() {
            return Ok(match self.heap.symbols.name(SymbolId(s)) {
                "INTEGER" | "SIGNED-BYTE" => Some(vec![(None, None)]),
                "FIXNUM" => Some(vec![(Some(mnf), Some(mpf))]),
                "BIGNUM" => Some(vec![
                    (None, Some(mnf.sub(&BigInt::one()))),
                    (Some(mpf.add(&BigInt::one())), None),
                ]),
                "BIT" => Some(vec![(Some(BigInt::zero()), Some(BigInt::one()))]),
                "UNSIGNED-BYTE" => Some(vec![(Some(BigInt::zero()), None)]),
                _ => None,
            });
        }
        if let Some(iv) = self.type_spec_int_interval(spec) {
            return Ok(Some(Self::intset_normalize(vec![iv])));
        }
        let Ok(parts) = self.heap.list_to_vec(spec) else {
            return Ok(None);
        };
        let Some(h) = parts.first().and_then(|v| v.as_symbol_raw()) else {
            return Ok(None);
        };
        match self.heap.symbols.name(SymbolId(h)) {
            "EQL" | "MEMBER" => {
                let mut ivs = Vec::new();
                for &v in &parts[1..] {
                    let Some(n) = self.heap.get_bigint(v) else {
                        return Ok(None);
                    };
                    ivs.push((Some(n.clone()), Some(n)));
                }
                Ok(Some(Self::intset_normalize(ivs)))
            }
            "OR" => {
                let mut acc = Vec::new();
                for &sub in &parts[1..] {
                    let Some(s) = self.type_spec_to_intset(sub, depth + 1)? else {
                        return Ok(None);
                    };
                    acc = Self::intset_union(&acc, &s);
                }
                Ok(Some(acc))
            }
            "AND" => {
                let mut pos: Option<Vec<(Option<BigInt>, Option<BigInt>)>> = None;
                let mut negs: Vec<Vec<(Option<BigInt>, Option<BigInt>)>> = Vec::new();
                let mut others: Vec<Value> = Vec::new();
                for &sub in &parts[1..] {
                    if let Some(s) = self.type_spec_to_intset(sub, depth + 1)? {
                        pos = Some(match pos {
                            None => s,
                            Some(cur) => Self::intset_intersect(&cur, &s),
                        });
                    } else if let Some(inner) = self.unwrap_not_type(sub) {
                        if let Some(ns) = self.type_spec_to_intset(inner, depth + 1)? {
                            negs.push(ns);
                        } else {
                            others.push(sub);
                        }
                    } else {
                        others.push(sub);
                    }
                }
                let Some(mut cur) = pos else {
                    return Ok(None);
                };
                for other in others {
                    let exp_other = self.expand_type_spec(other)?;
                    if let Some(inner) = self.unwrap_not_type(exp_other) {
                        if let Some(ns) = self.type_spec_to_intset(inner, depth + 1)? {
                            negs.push(ns);
                            continue;
                        }
                        if self.is_disjoint_from_integer(inner) {
                            continue;
                        }
                        return Ok(None);
                    }
                    let ok_super = exp_other.as_symbol_raw().is_some_and(|sr| {
                        matches!(
                            self.heap.symbols.name(SymbolId(sr)),
                            "T" | "ATOM" | "NUMBER" | "REAL" | "RATIONAL" | "INTEGER"
                        )
                    });
                    if ok_super {
                        continue;
                    }
                    return Ok(None);
                }
                for nset in negs {
                    cur = Self::intset_diff(&cur, &nset);
                }
                Ok(Some(cur))
            }
            _ => Ok(None),
        }
    }

    fn is_disjoint_from_integer(&self, v: Value) -> bool {
        let Some(sr) = v.as_symbol_raw() else {
            return false;
        };
        !matches!(
            self.heap.symbols.name(SymbolId(sr)),
            "T" | "ATOM"
                | "NUMBER"
                | "REAL"
                | "RATIONAL"
                | "INTEGER"
                | "FIXNUM"
                | "BIGNUM"
                | "BIT"
                | "UNSIGNED-BYTE"
                | "SIGNED-BYTE"
        )
    }

    fn upgrade_array_elem_key(&self, v: Value) -> Option<&'static str> {
        if self.is_wildcard_type(v) {
            return None;
        }
        if v.is_nil() {
            return Some("NIL");
        }
        if let Some(sr) = v.as_symbol_raw() {
            return Some(match self.heap.symbols.name(SymbolId(sr)) {
                "CHARACTER" | "BASE-CHAR" | "STANDARD-CHAR" => "CHARACTER",
                "BIT" => "BIT",
                "DOUBLE-FLOAT" | "LONG-FLOAT" => "DOUBLE-FLOAT",
                _ => "T",
            });
        }
        Some("T")
    }

    fn parse_array_dims_spec(&self, v: Value) -> Option<Vec<Option<usize>>> {
        if self.is_wildcard_type(v) {
            return None;
        }
        if let Some(n) = self.heap.get_int(v) {
            let r = usize::try_from(n.max(0)).ok()?;
            return Some(vec![None; r]);
        }
        if v.is_nil() {
            return Some(Vec::new());
        }
        if let Ok(items) = self.heap.list_to_vec(v) {
            let mut dims = Vec::with_capacity(items.len());
            for item in items {
                if self.is_wildcard_type(item) {
                    dims.push(None);
                } else {
                    let n = self.heap.get_int(item)?;
                    dims.push(usize::try_from(n.max(0)).ok());
                }
            }
            return Some(dims);
        }
        None
    }

    fn parse_array_type_union(
        &mut self,
        raw: Value,
        depth: usize,
    ) -> Result<Option<Vec<ArrayClause>>, ControlSignal> {
        if depth > 16 {
            return Ok(None);
        }
        const ALL_ELEMS: [&str; 5] = ["T", "CHARACTER", "BIT", "DOUBLE-FLOAT", "NIL"];
        let spec = self.expand_type_spec(raw)?;
        if spec.is_nil() {
            return Ok(Some(Vec::new()));
        }
        let expand_elem = |elem_opt: Option<&'static str>| -> Vec<&'static str> {
            if let Some(e) = elem_opt {
                vec![e]
            } else {
                ALL_ELEMS.to_vec()
            }
        };
        let expand_pair = |simple_only: bool| -> Vec<bool> {
            if simple_only {
                vec![true]
            } else {
                vec![true, false]
            }
        };
        if let Some(sr) = spec.as_symbol_raw() {
            let name = self.heap.symbols.name(SymbolId(sr));
            let mut out = Vec::new();
            match name {
                "ARRAY" => {
                    for s in expand_pair(false) {
                        for e in ALL_ELEMS {
                            out.push((s, e, None));
                        }
                    }
                    return Ok(Some(out));
                }
                "SIMPLE-ARRAY" => {
                    for e in ALL_ELEMS {
                        out.push((true, e, None));
                    }
                    return Ok(Some(out));
                }
                "VECTOR" => {
                    for s in expand_pair(false) {
                        for e in ALL_ELEMS {
                            out.push((s, e, Some(vec![None])));
                        }
                    }
                    return Ok(Some(out));
                }
                "SIMPLE-VECTOR" => {
                    out.push((true, "T", Some(vec![None])));
                    return Ok(Some(out));
                }
                "STRING" => {
                    for s in expand_pair(false) {
                        out.push((s, "CHARACTER", Some(vec![None])));
                        out.push((s, "NIL", Some(vec![None])));
                    }
                    return Ok(Some(out));
                }
                "SIMPLE-STRING" => {
                    out.push((true, "CHARACTER", Some(vec![None])));
                    out.push((true, "NIL", Some(vec![None])));
                    return Ok(Some(out));
                }
                "BASE-STRING" => {
                    for s in expand_pair(false) {
                        out.push((s, "CHARACTER", Some(vec![None])));
                    }
                    return Ok(Some(out));
                }
                "SIMPLE-BASE-STRING" => {
                    out.push((true, "CHARACTER", Some(vec![None])));
                    return Ok(Some(out));
                }
                "BIT-VECTOR" => {
                    for s in expand_pair(false) {
                        out.push((s, "BIT", Some(vec![None])));
                    }
                    return Ok(Some(out));
                }
                "SIMPLE-BIT-VECTOR" => {
                    out.push((true, "BIT", Some(vec![None])));
                    return Ok(Some(out));
                }
                _ => return Ok(None),
            }
        }
        let Ok(parts) = self.heap.list_to_vec(spec) else {
            return Ok(None);
        };
        let Some(hr) = parts.first().and_then(|v| v.as_symbol_raw()) else {
            return Ok(None);
        };
        let head = self.heap.symbols.name(SymbolId(hr));
        match head {
            "ARRAY" | "SIMPLE-ARRAY" => {
                let simple_only = head == "SIMPLE-ARRAY";
                let elem_opt = parts.get(1).and_then(|&v| self.upgrade_array_elem_key(v));
                let dims = parts
                    .get(2)
                    .and_then(|&v| self.parse_array_dims_spec(v));
                if let Some(d_arg) = parts.get(2)
                    && !self.is_wildcard_type(*d_arg)
                    && dims.is_none()
                {
                    return Ok(None);
                }
                let mut out = Vec::new();
                for s in expand_pair(simple_only) {
                    for e in expand_elem(elem_opt) {
                        out.push((s, e, dims.clone()));
                    }
                }
                Ok(Some(out))
            }
            "VECTOR" | "SIMPLE-VECTOR" | "STRING" | "SIMPLE-STRING" | "BASE-STRING"
            | "SIMPLE-BASE-STRING" | "BIT-VECTOR" | "SIMPLE-BIT-VECTOR" => {
                let simple_only = head.starts_with("SIMPLE-");
                let (elems, len_arg) = match head {
                    "VECTOR" => (
                        expand_elem(parts.get(1).and_then(|&v| self.upgrade_array_elem_key(v))),
                        parts.get(2).copied(),
                    ),
                    "SIMPLE-VECTOR" => (vec!["T"], parts.get(1).copied()),
                    "STRING" | "SIMPLE-STRING" => {
                        (vec!["CHARACTER", "NIL"], parts.get(1).copied())
                    }
                    "BASE-STRING" | "SIMPLE-BASE-STRING" => {
                        (vec!["CHARACTER"], parts.get(1).copied())
                    }
                    "BIT-VECTOR" | "SIMPLE-BIT-VECTOR" => (vec!["BIT"], parts.get(1).copied()),
                    _ => unreachable!(),
                };
                let len_opt = match len_arg {
                    Some(v) if !self.is_wildcard_type(v) => {
                        let Some(n) = self.heap.get_int(v) else {
                            return Ok(None);
                        };
                        let Ok(n_usize) = usize::try_from(n.max(0)) else {
                            return Ok(None);
                        };
                        Some(n_usize)
                    }
                    _ => None,
                };
                let mut out = Vec::new();
                for s in expand_pair(simple_only) {
                    for &e in &elems {
                        out.push((s, e, Some(vec![len_opt])));
                    }
                }
                Ok(Some(out))
            }
            "OR" => {
                let mut out = Vec::new();
                for &sub in &parts[1..] {
                    let Some(s) = self.parse_array_type_union(sub, depth + 1)? else {
                        return Ok(None);
                    };
                    out.extend(s);
                }
                Ok(Some(out))
            }
            _ => Ok(None),
        }
    }

    fn array_clause_is_subset(
        a: &(bool, &'static str, Option<Vec<Option<usize>>>),
        b: &(bool, &'static str, Option<Vec<Option<usize>>>),
    ) -> bool {
        if a.0 != b.0 || a.1 != b.1 {
            return false;
        }
        match (&b.2, &a.2) {
            (None, _) => true,
            (Some(_), None) => false,
            (Some(db), Some(da)) => {
                da.len() == db.len()
                    && da
                        .iter()
                        .zip(db.iter())
                        .all(|(x, y)| y.is_none() || x == y)
            }
        }
    }

    fn array_unions_overlap(u1: &[ArrayClause], u2: &[ArrayClause]) -> bool {
        for a in u1 {
            for b in u2 {
                if a.0 != b.0 || a.1 != b.1 {
                    continue;
                }
                let dims_ok = match (&a.2, &b.2) {
                    (None, _) | (_, None) => true,
                    (Some(da), Some(db)) => {
                        da.len() == db.len()
                            && da
                                .iter()
                                .zip(db.iter())
                                .all(|(x, y)| x.is_none() || y.is_none() || x == y)
                    }
                };
                if dims_ok {
                    return true;
                }
            }
        }
        false
    }

    fn type_root_bucket(&self, raw: Value) -> Option<&'static str> {
        if let Some(sr) = raw.as_symbol_raw() {
            let name = self.heap.symbols.name(SymbolId(sr));
            return match name {
                "CONS" => Some("CONS"),
                "SYMBOL" | "KEYWORD" | "BOOLEAN" | "NULL" => Some("SYMBOL"),
                "ARRAY" | "SIMPLE-ARRAY" | "VECTOR" | "SIMPLE-VECTOR" | "STRING"
                | "SIMPLE-STRING" | "BASE-STRING" | "SIMPLE-BASE-STRING" | "BIT-VECTOR"
                | "SIMPLE-BIT-VECTOR" => Some("ARRAY"),
                "NUMBER" | "REAL" | "RATIONAL" | "INTEGER" | "FIXNUM" | "BIGNUM" | "BIT"
                | "SIGNED-BYTE" | "UNSIGNED-BYTE" | "MOD" | "RATIO" | "FLOAT"
                | "SINGLE-FLOAT" | "DOUBLE-FLOAT" | "SHORT-FLOAT" | "LONG-FLOAT" | "COMPLEX" => {
                    Some("NUMBER")
                }
                "CHARACTER" | "BASE-CHAR" | "STANDARD-CHAR" | "EXTENDED-CHAR" => Some("CHARACTER"),
                "HASH-TABLE" => Some("HASH-TABLE"),
                "FUNCTION" | "COMPILED-FUNCTION" | "GENERIC-FUNCTION"
                | "STANDARD-GENERIC-FUNCTION" => Some("FUNCTION"),
                "READTABLE" => Some("READTABLE"),
                "PACKAGE" => Some("PACKAGE"),
                "PATHNAME" | "LOGICAL-PATHNAME" => Some("PATHNAME"),
                "STREAM" | "FILE-STREAM" | "STRING-STREAM" | "TWO-WAY-STREAM"
                | "BROADCAST-STREAM" | "CONCATENATED-STREAM" | "ECHO-STREAM"
                | "SYNONYM-STREAM" => Some("STREAM"),
                "RANDOM-STATE" => Some("RANDOM-STATE"),
                "RESTART" => Some("RESTART"),
                "STRUCTURE-OBJECT" => Some("STRUCTURE-OBJECT"),
                "CONDITION" | "SERIOUS-CONDITION" | "ERROR" | "SIMPLE-ERROR" | "TYPE-ERROR"
                | "SIMPLE-TYPE-ERROR" | "PROGRAM-ERROR" | "CONTROL-ERROR" | "FILE-ERROR"
                | "PACKAGE-ERROR" | "STREAM-ERROR" | "END-OF-FILE" | "PARSE-ERROR"
                | "READER-ERROR" | "PRINT-NOT-READABLE" | "CELL-ERROR"
                | "UNBOUND-VARIABLE" | "UNDEFINED-FUNCTION" | "UNBOUND-SLOT"
                | "ARITHMETIC-ERROR" | "DIVISION-BY-ZERO" | "FLOATING-POINT-OVERFLOW"
                | "FLOATING-POINT-UNDERFLOW" | "WARNING" | "STYLE-WARNING"
                | "SIMPLE-WARNING" | "SIMPLE-CONDITION" | "STORAGE-CONDITION" => Some("CONDITION"),
                other => {
                    let sym = SymbolId(sr);
                    if let Some(&cid) = self.class_by_name.get(&sym) {
                        let cond_cid = self
                            .heap
                            .symbols
                            .find_in(self.heap.symbols.cl_pkg, "CONDITION")
                            .and_then(|s| self.class_by_name.get(&s).copied());
                        let struct_cid = self
                            .heap
                            .symbols
                            .find_in(self.heap.symbols.cl_pkg, "STRUCTURE-OBJECT")
                            .and_then(|s| self.class_by_name.get(&s).copied());
                        let std_cid = self
                            .heap
                            .symbols
                            .find_in(self.heap.symbols.cl_pkg, "STANDARD-OBJECT")
                            .and_then(|s| self.class_by_name.get(&s).copied());
                        if cond_cid.is_some_and(|c| self.classes[cid.0 as usize].cpl.contains(&c)) {
                            return Some("CONDITION");
                        }
                        if struct_cid.is_some_and(|c| self.classes[cid.0 as usize].cpl.contains(&c)) {
                            return Some("STRUCTURE-OBJECT");
                        }
                        if std_cid.is_some_and(|c| self.classes[cid.0 as usize].cpl.contains(&c)) {
                            return Some("STANDARD-OBJECT");
                        }
                    }
                    let _ = other;
                    None
                }
            };
        }
        if raw.as_symbol_raw().is_none()
            && let Some(cid) = self.resolve_class_id(raw)
        {
            let cond_cid = self
                .heap
                .symbols
                .find_in(self.heap.symbols.cl_pkg, "CONDITION")
                .and_then(|s| self.class_by_name.get(&s).copied());
            let struct_cid = self
                .heap
                .symbols
                .find_in(self.heap.symbols.cl_pkg, "STRUCTURE-OBJECT")
                .and_then(|s| self.class_by_name.get(&s).copied());
            if cond_cid.is_some_and(|c| self.classes[cid.0 as usize].cpl.contains(&c)) {
                return Some("CONDITION");
            }
            if struct_cid.is_some_and(|c| self.classes[cid.0 as usize].cpl.contains(&c)) {
                return Some("STRUCTURE-OBJECT");
            }
            return Some("STANDARD-OBJECT");
        }
        if let Ok(parts) = self.heap.list_to_vec(raw)
            && let Some(hr) = parts.first().and_then(|v| v.as_symbol_raw())
        {
            return match self.heap.symbols.name(SymbolId(hr)) {
                "CONS" => Some("CONS"),
                "ARRAY" | "SIMPLE-ARRAY" | "VECTOR" | "SIMPLE-VECTOR" | "STRING"
                | "SIMPLE-STRING" | "BASE-STRING" | "SIMPLE-BASE-STRING" | "BIT-VECTOR"
                | "SIMPLE-BIT-VECTOR" => Some("ARRAY"),
                "INTEGER" | "MOD" | "UNSIGNED-BYTE" | "SIGNED-BYTE" | "RATIONAL" | "REAL"
                | "FLOAT" | "SINGLE-FLOAT" | "DOUBLE-FLOAT" | "SHORT-FLOAT" | "LONG-FLOAT"
                | "COMPLEX" => Some("NUMBER"),
                "FUNCTION" => Some("FUNCTION"),
                _ => None,
            };
        }
        None
    }

    fn number_sub_bucket(&self, raw: Value) -> Option<&'static str> {
        let head = self.type_spec_head_name(raw)?;
        match head {
            "INTEGER" | "FIXNUM" | "BIGNUM" | "BIT" | "SIGNED-BYTE" | "UNSIGNED-BYTE" | "MOD" => {
                Some("INTEGER")
            }
            "RATIO" => Some("RATIO"),
            "FLOAT" | "SINGLE-FLOAT" | "DOUBLE-FLOAT" | "SHORT-FLOAT" | "LONG-FLOAT" => {
                Some("FLOAT")
            }
            "COMPLEX" => Some("COMPLEX"),
            _ => None,
        }
    }

    fn types_are_disjoint(
        &mut self,
        raw_a: Value,
        raw_b: Value,
        depth: usize,
    ) -> Result<bool, ControlSignal> {
        if depth > 16 {
            return Ok(false);
        }
        let a = self.expand_type_spec(raw_a)?;
        let b = self.expand_type_spec(raw_b)?;
        if a.is_nil() || b.is_nil() {
            return Ok(true);
        }
        if let Ok(pa) = self.heap.list_to_vec(a)
            && let Some(ha) = pa.first().and_then(|v| v.as_symbol_raw())
        {
            match self.heap.symbols.name(SymbolId(ha)) {
                "OR" => {
                    for &sub in &pa[1..] {
                        if !self.types_are_disjoint(sub, b, depth + 1)? {
                            return Ok(false);
                        }
                    }
                    return Ok(true);
                }
                "AND" => {
                    for &sub in &pa[1..] {
                        if self.types_are_disjoint(sub, b, depth + 1)? {
                            return Ok(true);
                        }
                    }
                }
                "EQL" | "MEMBER" => {
                    for &m in &pa[1..] {
                        if self.check_typep(m, b)? {
                            return Ok(false);
                        }
                    }
                    return Ok(true);
                }
                "NOT" if pa.len() == 2 => {
                    return Ok(self.check_subtypep_depth(b, pa[1], depth + 1)?.0);
                }
                _ => {}
            }
        }
        if let Ok(pb) = self.heap.list_to_vec(b)
            && let Some(hb) = pb.first().and_then(|v| v.as_symbol_raw())
        {
            match self.heap.symbols.name(SymbolId(hb)) {
                "OR" => {
                    for &sub in &pb[1..] {
                        if !self.types_are_disjoint(a, sub, depth + 1)? {
                            return Ok(false);
                        }
                    }
                    return Ok(true);
                }
                "AND" => {
                    for &sub in &pb[1..] {
                        if self.types_are_disjoint(a, sub, depth + 1)? {
                            return Ok(true);
                        }
                    }
                }
                "EQL" | "MEMBER" => {
                    for &m in &pb[1..] {
                        if self.check_typep(m, a)? {
                            return Ok(false);
                        }
                    }
                    return Ok(true);
                }
                "NOT" if pb.len() == 2 => {
                    return Ok(self.check_subtypep_depth(a, pb[1], depth + 1)?.0);
                }
                _ => {}
            }
        }
        if let (Some(ia), Some(ib)) = (
            self.type_spec_to_intset(a, 0)?,
            self.type_spec_to_intset(b, 0)?,
        ) {
            return Ok(Self::intset_intersect(&ia, &ib).is_empty());
        }
        if let (Some(ua), Some(ub)) = (
            self.parse_array_type_union(a, 0)?,
            self.parse_array_type_union(b, 0)?,
        ) {
            return Ok(!Self::array_unions_overlap(&ua, &ub));
        }
        if let (Some(ba), Some(bb)) = (self.type_root_bucket(a), self.type_root_bucket(b)) {
            if ba != bb {
                let gf_overlap = matches!(
                    (ba, bb),
                    ("FUNCTION", "STANDARD-OBJECT") | ("STANDARD-OBJECT", "FUNCTION")
                );
                if !gf_overlap {
                    return Ok(true);
                }
            }
            if ba == "NUMBER"
                && let (Some(sa), Some(sb)) = (self.number_sub_bucket(a), self.number_sub_bucket(b))
                && sa != sb
            {
                return Ok(true);
            }
            if ba == "SYMBOL"
                && let (Some(na), Some(nb)) = (self.type_spec_head_name(a), self.type_spec_head_name(b))
                && matches!(
                    (na, nb),
                    ("KEYWORD", "BOOLEAN" | "NULL") | ("BOOLEAN" | "NULL", "KEYWORD")
                )
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn parse_cons_type(&self, t: Value) -> Option<(Value, Value)> {
        let is_star = |v: Value| {
            v.as_symbol_raw()
                .is_some_and(|s| self.heap.symbols.name(SymbolId(s)) == "*")
        };
        if let Some(sr) = t.as_symbol_raw() {
            if self.heap.symbols.name(SymbolId(sr)) == "CONS" {
                return Some((Value::T, Value::T));
            }
            return None;
        }
        if let Ok(parts) = self.heap.list_to_vec(t)
            && let Some(h) = parts.first().and_then(|v| v.as_symbol_raw())
            && self.heap.symbols.name(SymbolId(h)) == "CONS"
        {
            let car_t = parts
                .get(1)
                .copied()
                .map_or(Value::T, |v| if is_star(v) { Value::T } else { v });
            let cdr_t = parts
                .get(2)
                .copied()
                .map_or(Value::T, |v| if is_star(v) { Value::T } else { v });
            return Some((car_t, cdr_t));
        }
        None
    }

    /// Parses a numeric real interval type specifier:
    /// `(REAL|RATIONAL|INTEGER|FIXNUM|BIGNUM|RATIO|FLOAT|SINGLE-FLOAT|DOUBLE-FLOAT|SHORT-FLOAT|LONG-FLOAT [lo [hi]])`
    /// Returns `(kind_tag, lo, hi)` where `lo`/`hi` are `Option<(Value, bool_exclusive)>`.
    /// `kind_tag`: 0=REAL, 1=RATIONAL, 2=INTEGER, 3=RATIO, 4=FLOAT, 5=SINGLE-FLOAT, 6=DOUBLE-FLOAT.
    #[allow(clippy::type_complexity)]
    fn parse_real_interval(
        &self,
        t: Value,
    ) -> Option<(u8, Option<(Value, bool)>, Option<(Value, bool)>)> {
        let is_star = |v: Value| {
            v.as_symbol_raw()
                .is_some_and(|s| self.heap.symbols.name(SymbolId(s)) == "*")
        };
        let parse_bound = |v: Value| -> Option<Option<(Value, bool)>> {
            if is_star(v) {
                return Some(None);
            }
            if v.is_cons() {
                if let Ok(inner) = self.heap.list_to_vec(v)
                    && inner.len() == 1
                {
                    return Some(Some((inner[0], true)));
                }
                return None;
            }
            Some(Some((v, false)))
        };
        let kind_of = |name: &str| -> Option<u8> {
            match name {
                "REAL" => Some(0),
                "RATIONAL" => Some(1),
                "INTEGER" | "SIGNED-BYTE" => Some(2),
                "RATIO" => Some(3),
                "FLOAT" => Some(4),
                "SINGLE-FLOAT" | "SHORT-FLOAT" => Some(5),
                "DOUBLE-FLOAT" | "LONG-FLOAT" => Some(6),
                _ => None,
            }
        };
        if let Some(sr) = t.as_symbol_raw() {
            let name = self.heap.symbols.name(SymbolId(sr));
            if name == "FIXNUM" {
                return Some((
                    2,
                    Some((Value::from_fixnum(Value::MOST_NEGATIVE_FIXNUM), false)),
                    Some((Value::from_fixnum(Value::MOST_POSITIVE_FIXNUM), false)),
                ));
            }
            if name == "BIT" {
                return Some((
                    2,
                    Some((Value::from_fixnum(0), false)),
                    Some((Value::from_fixnum(1), false)),
                ));
            }
            if name == "UNSIGNED-BYTE" {
                return Some((2, Some((Value::from_fixnum(0), false)), None));
            }
            return kind_of(name).map(|k| (k, None, None));
        }
        if let Ok(parts) = self.heap.list_to_vec(t)
            && let Some(h) = parts.first().and_then(|v| v.as_symbol_raw())
        {
            let name = self.heap.symbols.name(SymbolId(h));
            if name == "MOD" && parts.len() == 2 {
                if let Some(n) = parts[1].as_fixnum()
                    && n > 0
                {
                    return Some((
                        2,
                        Some((Value::from_fixnum(0), false)),
                        Some((Value::from_fixnum(n - 1), false)),
                    ));
                }
                return None;
            }
            if name == "UNSIGNED-BYTE" || name == "SIGNED-BYTE" {
                return None;
            }
            let kind = kind_of(name)?;
            if parts.len() > 3 {
                return None;
            }
            let lo = if parts.len() >= 2 {
                parse_bound(parts[1])?
            } else {
                None
            };
            let hi = if parts.len() >= 3 {
                parse_bound(parts[2])?
            } else {
                None
            };
            return Some((kind, lo, hi));
        }
        None
    }

    fn real_kind_subkind(k1: u8, k2: u8) -> bool {
        if k1 == k2 || k2 == 0 {
            return true;
        }
        match k2 {
            1 => matches!(k1, 2 | 3),
            4 => matches!(k1, 5 | 6),
            _ => false,
        }
    }

    fn real_interval_is_empty(
        &self,
        kind: u8,
        lo: Option<(Value, bool)>,
        hi: Option<(Value, bool)>,
    ) -> bool {
        if let (Some((l, lex)), Some((h, hex))) = (lo, hi)
            && let Ok(ord) = self.num_cmp(l, h)
        {
            match ord {
                std::cmp::Ordering::Greater => return true,
                std::cmp::Ordering::Equal => {
                    if lex || hex {
                        return true;
                    }
                    // A RATIO cannot equal an integer.
                    if kind == 3 && (l.as_fixnum().is_some() || l.as_heap_number().is_some_and(|(k, _)| k == 1)) {
                        return true;
                    }
                }
                std::cmp::Ordering::Less => {
                    // For SINGLE-FLOAT / DOUBLE-FLOAT, check if two adjacent floats have exclusive bounds.
                    if lex && hex {
                        if kind == 5
                            && let (Some(lf), Some(hf)) = (l.as_f32(), h.as_f32())
                            && lf.next_up() >= hf
                        {
                            return true;
                        }
                        if kind == 6
                            && let (Some(lf), Some(hf)) =
                                (self.heap.get_double_f64(l), self.heap.get_double_f64(h))
                            && lf.next_up() >= hf
                        {
                            return true;
                        }
                    }
                }
            }
        }
        false
    }

    fn check_subtypep(
        &mut self,
        raw_t1: Value,
        raw_t2: Value,
    ) -> Result<(bool, bool), ControlSignal> {
        self.check_subtypep_depth(raw_t1, raw_t2, 0)
    }

    fn check_subtypep_depth(
        &mut self,
        raw_t1: Value,
        raw_t2: Value,
        depth: usize,
    ) -> Result<(bool, bool), ControlSignal> {
        if depth > 24 {
            return Ok((false, false));
        }
        let mut t1 = self.expand_type_spec(raw_t1)?;
        let mut t2 = self.expand_type_spec(raw_t2)?;

        let c1_obj = if t1.as_symbol_raw().is_none() {
            self.resolve_class_id(t1)
        } else {
            None
        };
        let c2_obj = if t2.as_symbol_raw().is_none() {
            self.resolve_class_id(t2)
        } else {
            None
        };
        if let (Some(c1), Some(c2)) = (c1_obj, c2_obj) {
            return Ok((self.classes[c1.0 as usize].cpl.contains(&c2), true));
        }
        if let Some(c1) = c1_obj {
            let ns = self.classes[c1.0 as usize].name;
            if ns.0 != 0 && self.class_by_name.get(&ns) == Some(&c1) {
                t1 = Value::from_symbol_raw(ns.0);
            }
        }
        if let Some(c2) = c2_obj {
            let ns = self.classes[c2.0 as usize].name;
            if ns.0 != 0 && self.class_by_name.get(&ns) == Some(&c2) {
                t2 = Value::from_symbol_raw(ns.0);
            }
        }

        if self.values_equal(t1, t2) {
            return Ok((true, true));
        }
        if t1.is_nil() {
            return Ok((true, true));
        }
        if t2 == Value::T {
            return Ok((true, true));
        }

        if let (Some(in1), Some(in2)) = (self.unwrap_not_type(t1), self.unwrap_not_type(t2)) {
            return self.check_subtypep_depth(in2, in1, depth + 1);
        }
        if let Some(in2) = self.unwrap_not_type(t2)
            && self.types_are_disjoint(t1, in2, 0)?
        {
            return Ok((true, true));
        }
        if let Some(in1) = self.unwrap_not_type(t1) {
            let or_sym = self.heap.symbols.intern_cl("OR");
            let rhs_or = self.heap.list(&[or_sym, in1, t2]);
            let (s, v) = self.check_subtypep_depth(Value::T, rhs_or, depth + 1)?;
            if s || v {
                return Ok((s, v));
            }
        }

        if t2
            .as_symbol_raw()
            .is_some_and(|sr| self.heap.symbols.name(SymbolId(sr)) == "ATOM")
            && self.is_disjoint_from_cons(t1)
        {
            return Ok((true, true));
        }

        if let (Some(s1), Some(s2)) = (
            self.type_spec_to_intset(t1, 0)?,
            self.type_spec_to_intset(t2, 0)?,
        ) {
            return Ok((Self::intset_is_subset(&s1, &s2), true));
        }
        if let Some(s1) = self.type_spec_to_intset(t1, 0)?
            && s1.is_empty()
        {
            return Ok((true, true));
        }
        if let (Some(u1), Some(u2)) = (
            self.parse_array_type_union(t1, 0)?,
            self.parse_array_type_union(t2, 0)?,
        ) {
            let ok = u1
                .iter()
                .all(|c1| u2.iter().any(|c2| Self::array_clause_is_subset(c1, c2)));
            return Ok((ok, true));
        }

        // Compound OR/AND/MEMBER/EQL decomposition
        if let Ok(p2) = self.heap.list_to_vec(t2)
            && let Some(h2) = p2.first().and_then(|v| v.as_symbol_raw())
        {
            match self.heap.symbols.name(SymbolId(h2)) {
                "OR" => {
                    for &sub in &p2[1..] {
                        if sub == Value::T || self.unwrap_not_type(sub).is_some_and(Value::is_nil) {
                            return Ok((true, true));
                        }
                        if self.check_subtypep_depth(t1, sub, depth + 1)?.0 {
                            return Ok((true, true));
                        }
                    }
                    let mut pos_terms = Vec::new();
                    let mut neg_inners = Vec::new();
                    for &sub in &p2[1..] {
                        if let Some(inner) = self.unwrap_not_type(sub) {
                            neg_inners.push(inner);
                        } else {
                            pos_terms.push(sub);
                        }
                    }
                    if !neg_inners.is_empty() {
                        for i in 0..neg_inners.len() {
                            for j in (i + 1)..neg_inners.len() {
                                if self.types_are_disjoint(neg_inners[i], neg_inners[j], 0)? {
                                    return Ok((true, true));
                                }
                            }
                        }
                        let and_sym = self.heap.symbols.intern_cl("AND");
                        let or_sym = self.heap.symbols.intern_cl("OR");
                        let mut lhs_vec = vec![and_sym];
                        if t1 != Value::T {
                            lhs_vec.push(t1);
                        }
                        lhs_vec.extend_from_slice(&neg_inners);
                        let new_lhs = if lhs_vec.len() == 2 {
                            lhs_vec[1]
                        } else {
                            self.heap.list(&lhs_vec)
                        };
                        let new_rhs = if pos_terms.is_empty() {
                            Value::NIL
                        } else if pos_terms.len() == 1 {
                            pos_terms[0]
                        } else {
                            let mut rv = vec![or_sym];
                            rv.extend_from_slice(&pos_terms);
                            self.heap.list(&rv)
                        };
                        let (s, v) = self.check_subtypep_depth(new_lhs, new_rhs, depth + 1)?;
                        if s || v {
                            return Ok((s, v));
                        }
                    }
                }
                "AND" => {
                    let mut all_ok = true;
                    for &sub in &p2[1..] {
                        let (s, v) = self.check_subtypep_depth(t1, sub, depth + 1)?;
                        if !s {
                            if v {
                                return Ok((false, true));
                            }
                            all_ok = false;
                        }
                    }
                    if all_ok {
                        return Ok((true, true));
                    }
                }
                _ => {}
            }
        }
        if let Ok(p1) = self.heap.list_to_vec(t1)
            && let Some(h1) = p1.first().and_then(|v| v.as_symbol_raw())
        {
            match self.heap.symbols.name(SymbolId(h1)) {
                "OR" => {
                    for &sub in &p1[1..] {
                        let (s, v) = self.check_subtypep_depth(sub, t2, depth + 1)?;
                        if !s {
                            return Ok((false, v));
                        }
                    }
                    return Ok((true, true));
                }
                "AND" => {
                    for &sub in &p1[1..] {
                        if sub.is_nil() || self.unwrap_not_type(sub).is_some_and(|n| n == Value::T) {
                            return Ok((true, true));
                        }
                    }
                    let branches = &p1[1..];
                    for i in 0..branches.len() {
                        for j in (i + 1)..branches.len() {
                            if self.types_are_disjoint(branches[i], branches[j], 0)? {
                                return Ok((true, true));
                            }
                        }
                    }
                    for &sub in branches {
                        if self.check_subtypep_depth(sub, t2, depth + 1)?.0 {
                            return Ok((true, true));
                        }
                    }
                    let mut pos_terms = Vec::new();
                    let mut neg_inners = Vec::new();
                    for &sub in branches {
                        if let Some(inner) = self.unwrap_not_type(sub) {
                            neg_inners.push(inner);
                        } else {
                            pos_terms.push(sub);
                        }
                    }
                    if !neg_inners.is_empty() {
                        let and_sym = self.heap.symbols.intern_cl("AND");
                        let or_sym = self.heap.symbols.intern_cl("OR");
                        let new_lhs = if pos_terms.is_empty() {
                            Value::T
                        } else if pos_terms.len() == 1 {
                            pos_terms[0]
                        } else {
                            let mut lv = vec![and_sym];
                            lv.extend_from_slice(&pos_terms);
                            self.heap.list(&lv)
                        };
                        let mut rhs_vec = vec![or_sym];
                        if !t2.is_nil() {
                            rhs_vec.push(t2);
                        }
                        rhs_vec.extend_from_slice(&neg_inners);
                        let new_rhs = if rhs_vec.len() == 2 {
                            rhs_vec[1]
                        } else if rhs_vec.len() == 1 {
                            Value::NIL
                        } else {
                            self.heap.list(&rhs_vec)
                        };
                        let (s, v) = self.check_subtypep_depth(new_lhs, new_rhs, depth + 1)?;
                        if s || v {
                            return Ok((s, v));
                        }
                    }
                }
                "EQL" | "MEMBER" => {
                    for &m in &p1[1..] {
                        if !self.check_typep(m, t2)? {
                            return Ok((false, true));
                        }
                    }
                    return Ok((true, true));
                }
                _ => {}
            }
        }

        if let (Some(c1), Some(n2)) = (c1_obj, self.type_spec_head_name(t2))
            && matches!(n2, "STANDARD-OBJECT" | "SLOT-OBJECT" | "STRUCTURE-OBJECT" | "CONDITION" | "ATOM")
        {
            if n2 == "ATOM" {
                return Ok((true, true));
            }
            if let Some(&c2) = self
                .heap
                .symbols
                .find_in(self.heap.symbols.cl_pkg, n2)
                .and_then(|s| self.class_by_name.get(&s))
            {
                return Ok((self.classes[c1.0 as usize].cpl.contains(&c2), true));
            }
        }

        if let (Some((lo1, hi1)), Some((lo2, hi2))) = (
            self.type_spec_int_interval(t1),
            self.type_spec_int_interval(t2),
        ) {
            let lo_ok = match (lo2, lo1) {
                (None, _) => true,
                (Some(_), None) => false,
                (Some(olo), Some(ilo)) => ilo >= olo,
            };
            let hi_ok = match (hi2, hi1) {
                (None, _) => true,
                (Some(_), None) => false,
                (Some(ohi), Some(ihi)) => ihi <= ohi,
            };
            return Ok((lo_ok && hi_ok, true));
        }

        // Empty (CONS a b) or pairwise (CONS a1 b1) vs (CONS a2 b2)
        if let Some((a1, b1)) = self.parse_cons_type(t1) {
            if self.check_subtypep_depth(a1, Value::NIL, depth + 1)?.0
                || self.check_subtypep_depth(b1, Value::NIL, depth + 1)?.0
            {
                return Ok((true, true));
            }
            if let Some((a2, b2)) = self.parse_cons_type(t2) {
                let (sa, va) = self.check_subtypep_depth(a1, a2, depth + 1)?;
                let (sb, vb) = self.check_subtypep_depth(b1, b2, depth + 1)?;
                if sa && sb {
                    return Ok((true, true));
                }
                if (!sa && va) || (!sb && vb) {
                    return Ok((false, true));
                }
                return Ok((false, false));
            }
        }

        // Real / Rational / Float / Integer interval subtypep
        if let Some((k1, lo1, hi1)) = self.parse_real_interval(t1) {
            if self.real_interval_is_empty(k1, lo1, hi1) {
                return Ok((true, true));
            }
            if let Some((k2, lo2, hi2)) = self.parse_real_interval(t2) {
                if self.real_interval_is_empty(k2, lo2, hi2) {
                    return Ok((false, true));
                }
                let mut kind_ok = Self::real_kind_subkind(k1, k2);
                // Special case: (RATIONAL n n) where n is an integer is a subtype of INTEGER.
                if !kind_ok
                    && k1 == 1
                    && k2 == 2
                    && let (Some((l1, false)), Some((h1, false))) = (lo1, hi1)
                    && self.num_cmp(l1, h1).ok() == Some(std::cmp::Ordering::Equal)
                    && (l1.as_fixnum().is_some()
                        || l1.as_heap_number().is_some_and(|(k, _)| k == 1))
                {
                    kind_ok = true;
                }
                if !kind_ok {
                    return Ok((false, true));
                }
                let lo_ok = match (lo2, lo1) {
                    (None, _) => true,
                    (Some(_), None) => false,
                    (Some((l2, ex2)), Some((l1, ex1))) => match self.num_cmp(l1, l2) {
                        Ok(std::cmp::Ordering::Greater) => true,
                        Ok(std::cmp::Ordering::Equal) => !ex2 || ex1,
                        _ => false,
                    },
                };
                let hi_ok = match (hi2, hi1) {
                    (None, _) => true,
                    (Some(_), None) => false,
                    (Some((h2, ex2)), Some((h1, ex1))) => match self.num_cmp(h1, h2) {
                        Ok(std::cmp::Ordering::Less) => true,
                        Ok(std::cmp::Ordering::Equal) => !ex2 || ex1,
                        _ => false,
                    },
                };
                return Ok((lo_ok && hi_ok, true));
            }
        }

        let n1 = self.type_spec_head_name(t1);
        let n2 = self.type_spec_head_name(t2);
        if let (Some(k1), Some(k2)) = (n1, n2) {
            let t2_is_unbounded = t2.as_symbol_raw().is_some();
            if self.type_spec_int_interval(t1).is_some()
                && t2_is_unbounded
                && matches!(k2, "INTEGER" | "SIGNED-BYTE" | "RATIONAL" | "REAL" | "NUMBER" | "ATOM")
            {
                return Ok((true, true));
            }
            let is_known_sub = match k1 {
                "BIGNUM" => {
                    t2_is_unbounded
                        && matches!(k2, "INTEGER" | "SIGNED-BYTE" | "RATIONAL" | "REAL" | "NUMBER")
                }
                "RATIO" => t2_is_unbounded && matches!(k2, "RATIONAL" | "REAL" | "NUMBER"),
                "RATIONAL" | "FLOAT" => t2_is_unbounded && matches!(k2, "REAL" | "NUMBER"),
                "SINGLE-FLOAT" | "DOUBLE-FLOAT" | "SHORT-FLOAT" | "LONG-FLOAT" => {
                    t2_is_unbounded && matches!(k2, "FLOAT" | "REAL" | "NUMBER")
                }
                "REAL" | "COMPLEX" => t2_is_unbounded && k2 == "NUMBER",
                "BOOLEAN" | "KEYWORD" => matches!(k2, "SYMBOL" | "ATOM"),
                "NULL" => matches!(k2, "LIST" | "SEQUENCE" | "SYMBOL" | "BOOLEAN" | "ATOM"),
                "CONS" => matches!(k2, "LIST" | "SEQUENCE"),
                "LIST" => k2 == "SEQUENCE",
                "BASE-CHAR" | "STANDARD-CHAR" | "EXTENDED-CHAR" => {
                    matches!(k2, "CHARACTER" | "ATOM")
                }
                "STRING" | "BASE-STRING" => {
                    matches!(k2, "STRING" | "VECTOR" | "ARRAY" | "SEQUENCE" | "ATOM")
                }
                "SIMPLE-STRING" | "SIMPLE-BASE-STRING" => matches!(
                    k2,
                    "STRING" | "SIMPLE-STRING" | "BASE-STRING" | "VECTOR" | "ARRAY" | "SIMPLE-ARRAY" | "SEQUENCE" | "ATOM"
                ),
                "BIT-VECTOR" => {
                    matches!(k2, "BIT-VECTOR" | "VECTOR" | "ARRAY" | "SEQUENCE" | "ATOM")
                }
                "SIMPLE-BIT-VECTOR" => matches!(
                    k2,
                    "BIT-VECTOR" | "VECTOR" | "ARRAY" | "SIMPLE-ARRAY" | "SEQUENCE" | "ATOM"
                ),
                "VECTOR" => matches!(k2, "VECTOR" | "ARRAY" | "SEQUENCE" | "ATOM"),
                "SIMPLE-VECTOR" => {
                    matches!(k2, "VECTOR" | "ARRAY" | "SIMPLE-ARRAY" | "SEQUENCE" | "ATOM")
                }
                "SIMPLE-ARRAY" => matches!(k2, "ARRAY" | "ATOM"),
                "COMPILED-FUNCTION" => matches!(k2, "FUNCTION" | "ATOM"),
                _ => false,
            };
            if is_known_sub {
                return Ok((true, true));
            }
            let decidable_non_sat_not =
                k2 != "SATISFIES" && k1 != "SATISFIES" && k1 != "NOT" && k2 != "NOT";
            if let (Some(s1), Some(s2)) = (t1.as_symbol_raw(), t2.as_symbol_raw())
                && let (Some(&c1), Some(&c2)) = (
                    self.class_by_name.get(&SymbolId(s1)),
                    self.class_by_name.get(&SymbolId(s2)),
                )
            {
                return Ok((self.classes[c1.0 as usize].cpl.contains(&c2), true));
            }
            if self.types_are_disjoint(t1, t2, 0)? {
                return Ok((false, true));
            }
            if decidable_non_sat_not {
                return Ok((false, true));
            }
        }
        Ok((false, false))
    }

    fn eval_typecase(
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
        let target = self.eval(args[0], env)?;
        for &clause in &args[1..] {
            let parts = self
                .heap
                .list_to_vec(clause)
                .map_err(|m| self.make_error("PROGRAM-ERROR", &m, clause))?;
            if parts.is_empty() {
                continue;
            }
            let matched = if let Some(ty_raw) = parts[0].as_symbol_raw()
                && matches!(self.heap.symbols.name(SymbolId(ty_raw)), "T" | "OTHERWISE")
            {
                true
            } else {
                self.check_typep(target, parts[0])?
            };
            if matched {
                return self.eval_body(&parts[1..], env);
            }
        }
        if exhaustive {
            return Err(self.make_error(
                "TYPE-ERROR",
                &format!("{} fell through ETYPECASE", self.heap.prin1(target)),
                target,
            ));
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
        let pattern = self.parse_lambda_list(args[0], true)?;
        let list_val = self.eval(args[1], env)?;

        let mut new_env = env.clone();
        let mut dynamic_restores = Vec::new();
        self.bind_destructuring_value(
            &pattern,
            list_val,
            None,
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

    fn register_builtin_class_hierarchy(
        &mut self,
        name: &str,
        supers: &[&str],
    ) -> rucl_core::ClassId {
        let sym_val = self.heap.symbols.intern_cl(name);
        let sym = SymbolId(sym_val.as_symbol_raw().unwrap());
        let class_id = rucl_core::ClassId(self.classes.len() as u32);
        let mut cpl = vec![class_id];
        let mut slots = Vec::new();
        let mut slot_initargs: Vec<Vec<SymbolId>> = Vec::new();
        let mut slot_class_owner: Vec<Option<rucl_core::ClassId>> = Vec::new();
        let mut slot_initfuncs = Vec::new();
        let mut read_only_slots = Vec::new();
        for super_name in supers {
            let s_val = self.heap.symbols.intern_cl(super_name);
            let s_sym = SymbolId(s_val.as_symbol_raw().unwrap());
            if let Some(&sup_id) = self.class_by_name.get(&s_sym) {
                let sup_meta = self.classes[sup_id.0 as usize].clone();
                for &anc in &sup_meta.cpl {
                    if !cpl.contains(&anc) {
                        cpl.push(anc);
                    }
                }
                for (i, &(ps, pi, pv)) in sup_meta.slots.iter().enumerate() {
                    if !slots.iter().any(|(es, _, _)| *es == ps) {
                        slots.push((ps, pi, pv));
                        slot_initargs.push(
                            sup_meta
                                .slot_initargs
                                .get(i)
                                .cloned()
                                .unwrap_or_else(|| pi.into_iter().collect()),
                        );
                        slot_class_owner
                            .push(sup_meta.slot_class_owner.get(i).copied().flatten());
                        slot_initfuncs.push(sup_meta.slot_initfuncs.get(i).copied().flatten());
                        read_only_slots
                            .push(sup_meta.read_only_slots.get(i).copied().unwrap_or(false));
                    }
                }
            }
        }
        self.classes.push(ClassMeta {
            id: class_id,
            name: sym,
            class_object: Value::NIL,
            cpl,
            read_only_slots,
            struct_initforms: Vec::new(),
            slot_initfuncs,
            slots,
            slot_initargs,
            slot_class_owner,
            class_slot_values: HashMap::new(),
            default_initargs: Vec::new(),
        });
        self.class_by_name.insert(sym, class_id);
        class_id
    }

    fn set_builtin_condition_slots(&mut self, cid: rucl_core::ClassId, extra: &[(&str, Value)]) {
        let cl_pkg = self.heap.symbols.cl_pkg;
        let kw_pkg = self.heap.symbols.keyword_pkg;
        let mut added = Vec::with_capacity(extra.len());
        for &(name, def_val) in extra {
            let slot_sym = SymbolId(self.heap.symbols.intern_in(cl_pkg, name).0);
            let kw_sym = SymbolId(self.heap.symbols.intern_in(kw_pkg, name).0);
            added.push((slot_sym, kw_sym, def_val));
        }
        let meta = &mut self.classes[cid.0 as usize];
        for (slot_sym, kw_sym, def_val) in added {
            if let Some(pos) = meta.slots.iter().position(|(s, _, _)| *s == slot_sym) {
                meta.slots[pos] = (slot_sym, Some(kw_sym), def_val);
                if let Some(ias) = meta.slot_initargs.get_mut(pos)
                    && !ias.contains(&kw_sym)
                {
                    ias.push(kw_sym);
                }
            } else {
                meta.slots.push((slot_sym, Some(kw_sym), def_val));
                meta.slot_initargs.push(vec![kw_sym]);
                meta.slot_class_owner.push(None);
                meta.slot_initfuncs.push(None);
                meta.read_only_slots.push(false);
            }
        }
    }

    fn builtin_class_id(&self, val: Value) -> Option<rucl_core::ClassId> {
        let name = match val.tag() {
            Tag::Fixnum => "FIXNUM",
            Tag::SingleFloat => "SINGLE-FLOAT",
            Tag::HeapNumber => match val.as_heap_number()?.0 {
                0 => "DOUBLE-FLOAT",
                1 => "INTEGER",
                2 => "RATIO",
                3 => "COMPLEX",
                _ => "NUMBER",
            },
            Tag::Char => "CHARACTER",
            Tag::Symbol => {
                if val.is_nil() {
                    "NULL"
                } else if val
                    .as_symbol_raw()
                    .is_some_and(|sr| self.heap.symbols.is_keyword(SymbolId(sr)))
                {
                    "KEYWORD"
                } else {
                    "SYMBOL"
                }
            }
            Tag::Cons => "CONS",
            Tag::Function => {
                if val.as_function().is_some_and(|(k, _)| k == 3) {
                    "STANDARD-GENERIC-FUNCTION"
                } else {
                    "FUNCTION"
                }
            }
            Tag::ShortStr => "STRING",
            Tag::Vector => {
                if self.is_readtable_val(val) {
                    "READTABLE"
                } else if let Some(kind) = self.stream_compound_kind(val) {
                    match kind {
                        "BROADCAST" => "BROADCAST-STREAM",
                        "CONCATENATED" => "CONCATENATED-STREAM",
                        "TWO-WAY" => "TWO-WAY-STREAM",
                        "ECHO" => "ECHO-STREAM",
                        "SYNONYM" => "SYNONYM-STREAM",
                        _ => "STREAM",
                    }
                } else {
                    let (sub, idx) = val.as_vector()?;
                    if sub == 1 && self.file_streams.contains_key(&idx) {
                        "FILE-STREAM"
                    } else if sub == 1 && self.string_stream_modes.contains_key(&idx) {
                        "STRING-STREAM"
                    } else if sub == 1 {
                        "STRING"
                    } else if sub == 5 {
                        "BIT-VECTOR"
                    } else if sub == 9 || self.heap.hash_table_id(val).is_some() {
                        "HASH-TABLE"
                    } else if self
                        .heap
                        .vector_dimensions(val)
                        .is_some_and(|d| d.len() != 1)
                    {
                        "ARRAY"
                    } else {
                        "VECTOR"
                    }
                }
            }
            Tag::Instance | Tag::Unbound => return None,
        };
        let cl_pkg = self.heap.symbols.cl_pkg;
        let sym = self.heap.symbols.find_in(cl_pkg, name)?;
        self.class_by_name.get(&sym).copied()
    }

    fn register_builtin_classes(&mut self) {
        self.register_builtin_class_hierarchy("T", &[]);
        self.register_builtin_class_hierarchy("SLOT-OBJECT", &["T"]);
        self.register_builtin_class_hierarchy("STANDARD-OBJECT", &["SLOT-OBJECT", "T"]);
        self.register_builtin_class_hierarchy("STRUCTURE-OBJECT", &["SLOT-OBJECT", "T"]);
        self.register_builtin_class_hierarchy("CLASS", &["STANDARD-OBJECT", "T"]);
        if let Some(&class_cid) = self.heap.symbols.find_in(self.heap.symbols.cl_pkg, "CLASS").and_then(|s| self.class_by_name.get(&s)) {
            self.set_builtin_condition_slots(class_cid, &[("NAME", Value::UNBOUND)]);
        }
        self.register_builtin_class_hierarchy(
            "STANDARD-CLASS",
            &["CLASS", "STANDARD-OBJECT", "T"],
        );
        self.register_builtin_class_hierarchy(
            "BUILT-IN-CLASS",
            &["CLASS", "STANDARD-OBJECT", "T"],
        );
        self.register_builtin_class_hierarchy(
            "STRUCTURE-CLASS",
            &["CLASS", "STANDARD-OBJECT", "T"],
        );
        self.package_class_id = self.register_builtin_class_hierarchy("PACKAGE", &["T"]);
        self.register_builtin_class_hierarchy("SEQUENCE", &["T"]);
        self.register_builtin_class_hierarchy("ARRAY", &["T"]);
        self.register_builtin_class_hierarchy("SIMPLE-ARRAY", &["ARRAY", "T"]);
        self.register_builtin_class_hierarchy("VECTOR", &["ARRAY", "SEQUENCE", "T"]);
        self.register_builtin_class_hierarchy(
            "SIMPLE-VECTOR",
            &["VECTOR", "SIMPLE-ARRAY", "ARRAY", "SEQUENCE", "T"],
        );
        self.register_builtin_class_hierarchy("BIT-VECTOR", &["VECTOR", "ARRAY", "SEQUENCE", "T"]);
        self.register_builtin_class_hierarchy(
            "SIMPLE-BIT-VECTOR",
            &["BIT-VECTOR", "VECTOR", "SIMPLE-ARRAY", "ARRAY", "SEQUENCE", "T"],
        );
        self.register_builtin_class_hierarchy("STRING", &["VECTOR", "ARRAY", "SEQUENCE", "T"]);
        self.register_builtin_class_hierarchy(
            "SIMPLE-STRING",
            &["STRING", "VECTOR", "SIMPLE-ARRAY", "ARRAY", "SEQUENCE", "T"],
        );
        self.register_builtin_class_hierarchy(
            "BASE-STRING",
            &["STRING", "VECTOR", "ARRAY", "SEQUENCE", "T"],
        );
        self.register_builtin_class_hierarchy(
            "SIMPLE-BASE-STRING",
            &["BASE-STRING", "SIMPLE-STRING", "STRING", "VECTOR", "SIMPLE-ARRAY", "ARRAY", "SEQUENCE", "T"],
        );
        self.register_builtin_class_hierarchy("LIST", &["SEQUENCE", "T"]);
        self.register_builtin_class_hierarchy("CONS", &["LIST", "SEQUENCE", "T"]);
        self.register_builtin_class_hierarchy("SYMBOL", &["T"]);
        self.register_builtin_class_hierarchy("KEYWORD", &["SYMBOL", "T"]);
        self.register_builtin_class_hierarchy("NULL", &["SYMBOL", "LIST", "SEQUENCE", "T"]);
        self.register_builtin_class_hierarchy("NUMBER", &["T"]);
        self.register_builtin_class_hierarchy("REAL", &["NUMBER", "T"]);
        self.register_builtin_class_hierarchy("RATIONAL", &["REAL", "NUMBER", "T"]);
        self.register_builtin_class_hierarchy("INTEGER", &["RATIONAL", "REAL", "NUMBER", "T"]);
        self.register_builtin_class_hierarchy("FIXNUM", &["INTEGER", "RATIONAL", "REAL", "NUMBER", "T"]);
        self.register_builtin_class_hierarchy("BIGNUM", &["INTEGER", "RATIONAL", "REAL", "NUMBER", "T"]);
        self.register_builtin_class_hierarchy("RATIO", &["RATIONAL", "REAL", "NUMBER", "T"]);
        self.register_builtin_class_hierarchy("FLOAT", &["REAL", "NUMBER", "T"]);
        self.register_builtin_class_hierarchy("SHORT-FLOAT", &["FLOAT", "REAL", "NUMBER", "T"]);
        self.register_builtin_class_hierarchy("SINGLE-FLOAT", &["FLOAT", "REAL", "NUMBER", "T"]);
        self.register_builtin_class_hierarchy("DOUBLE-FLOAT", &["FLOAT", "REAL", "NUMBER", "T"]);
        self.register_builtin_class_hierarchy("LONG-FLOAT", &["FLOAT", "REAL", "NUMBER", "T"]);
        self.register_builtin_class_hierarchy("COMPLEX", &["NUMBER", "T"]);
        self.register_builtin_class_hierarchy("CHARACTER", &["T"]);
        self.register_builtin_class_hierarchy("BASE-CHAR", &["CHARACTER", "T"]);
        self.register_builtin_class_hierarchy("STANDARD-CHAR", &["BASE-CHAR", "CHARACTER", "T"]);
        self.register_builtin_class_hierarchy("HASH-TABLE", &["T"]);
        self.pathname_cid = self.register_builtin_class_hierarchy("PATHNAME", &["T"]);
        self.set_builtin_condition_slots(
            self.pathname_cid,
            &[
                ("HOST", Value::NIL),
                ("DEVICE", Value::NIL),
                ("DIRECTORY", Value::NIL),
                ("NAME", Value::NIL),
                ("TYPE", Value::NIL),
                ("VERSION", Value::NIL),
            ],
        );
        self.logical_pathname_cid =
            self.register_builtin_class_hierarchy("LOGICAL-PATHNAME", &["PATHNAME", "T"]);
        self.register_builtin_class_hierarchy("READTABLE", &["T"]);
        self.register_builtin_class_hierarchy("RANDOM-STATE", &["T"]);
        self.register_builtin_class_hierarchy("FUNCTION", &["T"]);
        self.register_builtin_class_hierarchy("COMPILED-FUNCTION", &["FUNCTION", "T"]);
        self.register_builtin_class_hierarchy("METHOD", &["STANDARD-OBJECT", "SLOT-OBJECT", "T"]);
        self.register_builtin_class_hierarchy(
            "STANDARD-METHOD",
            &["METHOD", "STANDARD-OBJECT", "SLOT-OBJECT", "T"],
        );
        self.register_builtin_class_hierarchy(
            "METHOD-COMBINATION",
            &["STANDARD-OBJECT", "SLOT-OBJECT", "T"],
        );
        self.register_builtin_class_hierarchy(
            "GENERIC-FUNCTION",
            &["FUNCTION", "STANDARD-OBJECT", "SLOT-OBJECT", "T"],
        );
        self.register_builtin_class_hierarchy(
            "STANDARD-GENERIC-FUNCTION",
            &["GENERIC-FUNCTION", "FUNCTION", "STANDARD-OBJECT", "SLOT-OBJECT", "T"],
        );
        self.register_builtin_class_hierarchy("STREAM", &["T"]);
        self.register_builtin_class_hierarchy("FILE-STREAM", &["STREAM", "T"]);
        self.register_builtin_class_hierarchy("STRING-STREAM", &["STREAM", "T"]);
        self.register_builtin_class_hierarchy("BROADCAST-STREAM", &["STREAM", "T"]);
        self.register_builtin_class_hierarchy("CONCATENATED-STREAM", &["STREAM", "T"]);
        self.register_builtin_class_hierarchy("ECHO-STREAM", &["STREAM", "T"]);
        self.register_builtin_class_hierarchy("SYNONYM-STREAM", &["STREAM", "T"]);
        self.register_builtin_class_hierarchy("TWO-WAY-STREAM", &["STREAM", "T"]);
        self.register_builtin_class_hierarchy("CONDITION", &["T"]);
        self.register_builtin_class_hierarchy("SERIOUS-CONDITION", &["CONDITION", "T"]);
        self.register_builtin_class_hierarchy("WARNING", &["CONDITION", "T"]);
        self.register_builtin_class_hierarchy("ERROR", &["SERIOUS-CONDITION", "CONDITION", "T"]);
        let sc_cid = self.register_builtin_class_hierarchy("SIMPLE-CONDITION", &["CONDITION"]);
        self.set_builtin_condition_slots(
            sc_cid,
            &[
                ("FORMAT-CONTROL", Value::UNBOUND),
                ("FORMAT-ARGUMENTS", Value::NIL),
            ],
        );
        self.register_builtin_class_hierarchy(
            "SIMPLE-ERROR",
            &[
                "SIMPLE-CONDITION",
                "ERROR",
                "SERIOUS-CONDITION",
                "CONDITION",
            ],
        );
        self.register_builtin_class_hierarchy(
            "SIMPLE-WARNING",
            &["SIMPLE-CONDITION", "WARNING", "CONDITION"],
        );
        let te_cid = self.register_builtin_class_hierarchy(
            "TYPE-ERROR",
            &["ERROR", "SERIOUS-CONDITION", "CONDITION"],
        );
        self.set_builtin_condition_slots(
            te_cid,
            &[
                ("DATUM", Value::UNBOUND),
                ("EXPECTED-TYPE", Value::UNBOUND),
            ],
        );
        self.register_builtin_class_hierarchy(
            "SIMPLE-TYPE-ERROR",
            &[
                "SIMPLE-CONDITION",
                "TYPE-ERROR",
                "ERROR",
                "SERIOUS-CONDITION",
                "CONDITION",
            ],
        );
        self.register_builtin_class_hierarchy(
            "INDEX-ERROR",
            &["TYPE-ERROR", "ERROR", "SERIOUS-CONDITION", "CONDITION"],
        );
        self.register_builtin_class_hierarchy(
            "STORAGE-CONDITION",
            &["SERIOUS-CONDITION", "CONDITION"],
        );
        self.register_builtin_class_hierarchy(
            "PROGRAM-ERROR",
            &["ERROR", "SERIOUS-CONDITION", "CONDITION"],
        );
        self.register_builtin_class_hierarchy(
            "CONTROL-ERROR",
            &["ERROR", "SERIOUS-CONDITION", "CONDITION"],
        );
        let ce_cid = self.register_builtin_class_hierarchy(
            "CELL-ERROR",
            &["ERROR", "SERIOUS-CONDITION", "CONDITION"],
        );
        self.set_builtin_condition_slots(ce_cid, &[("NAME", Value::UNBOUND)]);
        self.register_builtin_class_hierarchy(
            "UNBOUND-VARIABLE",
            &["CELL-ERROR", "ERROR", "SERIOUS-CONDITION", "CONDITION"],
        );
        self.register_builtin_class_hierarchy(
            "UNDEFINED-FUNCTION",
            &["CELL-ERROR", "ERROR", "SERIOUS-CONDITION", "CONDITION"],
        );
        let ae_cid = self.register_builtin_class_hierarchy(
            "ARITHMETIC-ERROR",
            &["ERROR", "SERIOUS-CONDITION", "CONDITION"],
        );
        self.set_builtin_condition_slots(
            ae_cid,
            &[("OPERATION", Value::UNBOUND), ("OPERANDS", Value::UNBOUND)],
        );
        self.register_builtin_class_hierarchy(
            "DIVISION-BY-ZERO",
            &[
                "ARITHMETIC-ERROR",
                "ERROR",
                "SERIOUS-CONDITION",
                "CONDITION",
            ],
        );
        let se_cid = self.register_builtin_class_hierarchy(
            "STREAM-ERROR",
            &["ERROR", "SERIOUS-CONDITION", "CONDITION"],
        );
        self.set_builtin_condition_slots(se_cid, &[("STREAM", Value::UNBOUND)]);
        self.register_builtin_class_hierarchy(
            "END-OF-FILE",
            &["STREAM-ERROR", "ERROR", "SERIOUS-CONDITION", "CONDITION"],
        );
        self.register_builtin_class_hierarchy(
            "PARSE-ERROR",
            &["ERROR", "SERIOUS-CONDITION", "CONDITION"],
        );
        self.register_builtin_class_hierarchy(
            "READER-ERROR",
            &[
                "PARSE-ERROR",
                "STREAM-ERROR",
                "ERROR",
                "SERIOUS-CONDITION",
                "CONDITION",
            ],
        );
        let fe_cid = self.register_builtin_class_hierarchy(
            "FILE-ERROR",
            &["ERROR", "SERIOUS-CONDITION", "CONDITION"],
        );
        self.set_builtin_condition_slots(fe_cid, &[("PATHNAME", Value::UNBOUND)]);
        let pe_cid = self.register_builtin_class_hierarchy(
            "PACKAGE-ERROR",
            &["ERROR", "SERIOUS-CONDITION", "CONDITION"],
        );
        self.set_builtin_condition_slots(pe_cid, &[("PACKAGE", Value::UNBOUND)]);
        self.register_builtin_class_hierarchy("STYLE-WARNING", &["WARNING", "CONDITION"]);
        let us_cid = self.register_builtin_class_hierarchy(
            "UNBOUND-SLOT",
            &["CELL-ERROR", "ERROR", "SERIOUS-CONDITION", "CONDITION"],
        );
        self.set_builtin_condition_slots(
            us_cid,
            &[("NAME", Value::UNBOUND), ("INSTANCE", Value::UNBOUND)],
        );
        let pnr_cid = self.register_builtin_class_hierarchy(
            "PRINT-NOT-READABLE",
            &["ERROR", "SERIOUS-CONDITION", "CONDITION"],
        );
        self.set_builtin_condition_slots(pnr_cid, &[("OBJECT", Value::UNBOUND)]);
        self.register_builtin_class_hierarchy(
            "FLOATING-POINT-OVERFLOW",
            &["ARITHMETIC-ERROR", "ERROR", "SERIOUS-CONDITION", "CONDITION"],
        );
        self.register_builtin_class_hierarchy(
            "FLOATING-POINT-UNDERFLOW",
            &["ARITHMETIC-ERROR", "ERROR", "SERIOUS-CONDITION", "CONDITION"],
        );
        self.register_builtin_class_hierarchy(
            "FLOATING-POINT-INEXACT",
            &["ARITHMETIC-ERROR", "ERROR", "SERIOUS-CONDITION", "CONDITION"],
        );
        self.register_builtin_class_hierarchy(
            "FLOATING-POINT-INVALID-OPERATION",
            &["ARITHMETIC-ERROR", "ERROR", "SERIOUS-CONDITION", "CONDITION"],
        );
        self.restart_class_id = self.register_builtin_class_hierarchy("RESTART", &["T"]);

        let cond_cid = self
            .heap
            .symbols
            .find_in(self.heap.symbols.cl_pkg, "CONDITION")
            .and_then(|s| self.class_by_name.get(&s).copied());
        let n_classes = self.classes.len();
        for idx in 0..n_classes {
            let cid = rucl_core::ClassId(idx as u32);
            let cname = self.heap.symbols.name(self.classes[idx].name);
            let meta_name = if cname == "STRUCTURE-OBJECT" {
                "STRUCTURE-CLASS"
            } else if matches!(
                cname,
                "STANDARD-OBJECT"
                    | "SLOT-OBJECT"
                    | "GENERIC-FUNCTION"
                    | "STANDARD-GENERIC-FUNCTION"
                    | "METHOD"
                    | "STANDARD-METHOD"
                    | "METHOD-COMBINATION"
                    | "CLASS"
                    | "STANDARD-CLASS"
                    | "STRUCTURE-CLASS"
                    | "BUILT-IN-CLASS"
                    | "CONDITION"
            ) || cond_cid
                .is_some_and(|cc| self.classes[idx].cpl.contains(&cc))
            {
                "STANDARD-CLASS"
            } else {
                "BUILT-IN-CLASS"
            };
            let _ = self.init_class_object(cid, meta_name);
        }
    }

    pub(crate) fn init_class_object(
        &mut self,
        cid: rucl_core::ClassId,
        metaclass_name: &str,
    ) -> Value {
        let meta_sym = self.heap.symbols.intern_cl(metaclass_name);
        let Some(meta_sr) = meta_sym.as_symbol_raw() else {
            return Value::NIL;
        };
        let Some(&meta_cid) = self.class_by_name.get(&SymbolId(meta_sr)) else {
            return Value::NIL;
        };
        let name_val = Value::from_symbol_raw(self.classes[cid.0 as usize].name.0);
        let obj = self.heap.alloc_instance(meta_cid, vec![name_val]);
        if let Some((_, inst_idx)) = obj.as_instance() {
            self.class_id_by_object.insert(inst_idx, cid);
        }
        self.classes[cid.0 as usize].class_object = obj;
        obj
    }

    #[inline]
    pub(crate) fn resolve_class_id(&self, val: Value) -> Option<rucl_core::ClassId> {
        if let Some(s_raw) = val.as_symbol_raw() {
            return self.class_by_name.get(&SymbolId(s_raw)).copied();
        }
        if let Some((_, inst_idx)) = val.as_instance() {
            return self.class_id_by_object.get(&inst_idx).copied();
        }
        None
    }

    #[inline]
    pub fn is_builtin_cl_macro(&self, sym: SymbolId) -> bool {
        let entry = self.heap.symbols.get(sym);
        if entry.package != self.heap.symbols.cl_pkg {
            return false;
        }
        matches!(
            self.heap.symbols.name(sym),
            "ASSERT"
                | "CASE"
                | "CCASE"
                | "ECASE"
                | "DECLAIM"
                | "DEFCLASS"
                | "DEFCONSTANT"
                | "DEFGENERIC"
                | "DEFINE-COMPILER-MACRO"
                | "DEFINE-CONDITION"
                | "DEFINE-MODIFY-MACRO"
                | "DEFINE-SETF-EXPANDER"
                | "DEFINE-SYMBOL-MACRO"
                | "DEFMACRO"
                | "DEFMETHOD"
                | "DEFPACKAGE"
                | "DEFPARAMETER"
                | "DEFVAR"
                | "DEFSETF"
                | "DEFSTRUCT"
                | "DEFTYPE"
                | "DEFUN"
                | "DESTRUCTURING-BIND"
                | "DO"
                | "DO*"
                | "DO-SYMBOLS"
                | "DO-EXTERNAL-SYMBOLS"
                | "DO-ALL-SYMBOLS"
                | "HANDLER-BIND"
                | "HANDLER-CASE"
                | "IGNORE-ERRORS"
                | "IN-PACKAGE"
                | "INCF"
                | "DECF"
                | "LAMBDA"
                | "LOOP"
                | "MULTIPLE-VALUE-BIND"
                | "MULTIPLE-VALUE-LIST"
                | "MULTIPLE-VALUE-SETQ"
                | "PROG2"
                | "PSETQ"
                | "RESTART-BIND"
                | "RESTART-CASE"
                | "ROTATEF"
                | "SETF"
                | "PSETF"
                | "SHIFTF"
                | "STEP"
                | "TRACE"
                | "UNTRACE"
                | "TYPECASE"
                | "CTYPECASE"
                | "ETYPECASE"
                | "WITH-CONDITION-RESTARTS"
                | "WITH-INPUT-FROM-STRING"
                | "WITH-OPEN-FILE"
                | "WITH-OUTPUT-TO-STRING"
                | "WITH-PACKAGE-ITERATOR"
                | "WITH-SIMPLE-RESTART"
                | "WITH-SLOTS"
        )
    }

    #[inline]
    pub(crate) fn is_pathname_val(&self, v: Value) -> bool {
        self.instance_class_and_idx(v)
            .is_some_and(|(cid, _)| cid == self.pathname_cid || cid == self.logical_pathname_cid)
    }

    #[inline]
    pub(crate) fn is_logical_pathname_val(&self, v: Value) -> bool {
        self.instance_class_and_idx(v)
            .is_some_and(|(cid, _)| cid == self.logical_pathname_cid)
    }

    pub(crate) fn pathname_slots(&self, v: Value) -> Option<[Value; 6]> {
        let (cid, inst_idx) = self.instance_class_and_idx(v)?;
        if cid != self.pathname_cid && cid != self.logical_pathname_cid {
            return None;
        }
        let s = self.heap.instances.get(inst_idx as usize)?;
        if s.len() < 6 {
            return None;
        }
        Some([s[0], s[1], s[2], s[3], s[4], s[5]])
    }

    pub(crate) fn alloc_pathname(&mut self, logical: bool, slots: [Value; 6]) -> Value {
        let cid = if logical {
            self.logical_pathname_cid
        } else {
            self.pathname_cid
        };
        self.heap.alloc_instance(cid, slots.to_vec())
    }

    pub(crate) fn parse_pathname_str(&mut self, s: &str) -> Value {
        if let Some((host_raw, rest)) = s.split_once(':')
            && !host_raw.is_empty()
            && !host_raw.contains('/')
            && host_raw
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            let host_up = host_raw.to_ascii_uppercase();
            if self.logical_hosts.contains_key(&host_up) {
                let host_val = self.heap.alloc_str(&host_up);
                let dev_val = self.heap.symbols.intern(":UNSPECIFIC");
                let (dir_opt, file_raw) = match rest.rfind(';') {
                    Some(idx) => (Some(&rest[..=idx]), &rest[idx + 1..]),
                    None => (None, rest),
                };
                let dir_val = if let Some(dir_part) = dir_opt {
                    let is_rel = dir_part.starts_with(';');
                    let mut items = Vec::new();
                    items.push(if is_rel {
                        self.heap.symbols.intern(":RELATIVE")
                    } else {
                        self.heap.symbols.intern(":ABSOLUTE")
                    });
                    for seg in dir_part.split(';').filter(|p| !p.is_empty()) {
                        if seg == "*" {
                            items.push(self.heap.symbols.intern(":WILD"));
                        } else if seg == "**" {
                            items.push(self.heap.symbols.intern(":WILD-INFERIORS"));
                        } else {
                            items.push(self.heap.alloc_str(&seg.to_ascii_uppercase()));
                        }
                    }
                    self.heap.list(&items)
                } else {
                    Value::NIL
                };
                let (name_val, type_val, ver_val) = if file_raw.is_empty() {
                    (Value::NIL, Value::NIL, Value::NIL)
                } else {
                    let parts: Vec<&str> = file_raw.split('.').collect();
                    let nv = match parts.first().copied() {
                        Some("") | None => Value::NIL,
                        Some("*") => self.heap.symbols.intern(":WILD"),
                        Some(p) => self.heap.alloc_str(&p.to_ascii_uppercase()),
                    };
                    let tv = match parts.get(1).copied() {
                        Some("") | None => Value::NIL,
                        Some("*") => self.heap.symbols.intern(":WILD"),
                        Some(p) => self.heap.alloc_str(&p.to_ascii_uppercase()),
                    };
                    let vv = match parts.get(2).copied() {
                        Some("") | None => Value::NIL,
                        Some("*") => self.heap.symbols.intern(":WILD"),
                        Some(p) if p.eq_ignore_ascii_case("NEWEST") => {
                            self.heap.symbols.intern(":NEWEST")
                        }
                        Some(p) => match p.parse::<i64>() {
                            Ok(n) if n > 0 => Value::from_fixnum(n),
                            _ => Value::NIL,
                        },
                    };
                    (nv, tv, vv)
                };
                return self.alloc_pathname(true, [host_val, dev_val, dir_val, name_val, type_val, ver_val]);
            }
        }
        let (dir_opt, file_raw) = match s.rfind('/') {
            Some(idx) => (Some(&s[..=idx]), &s[idx + 1..]),
            None => (None, s),
        };
        let dir_val = if let Some(dir_part) = dir_opt {
            let mut items = Vec::new();
            items.push(if s.starts_with('/') {
                self.heap.symbols.intern(":ABSOLUTE")
            } else {
                self.heap.symbols.intern(":RELATIVE")
            });
            for seg in dir_part.split('/').filter(|p| !p.is_empty() && *p != ".") {
                if seg == ".." {
                    items.push(self.heap.symbols.intern(":UP"));
                } else if seg == "*" {
                    items.push(self.heap.symbols.intern(":WILD"));
                } else if seg == "**" {
                    items.push(self.heap.symbols.intern(":WILD-INFERIORS"));
                } else {
                    items.push(self.heap.alloc_str(seg));
                }
            }
            self.heap.list(&items)
        } else {
            Value::NIL
        };
        let (name_val, type_val) = if file_raw.is_empty() {
            (Value::NIL, Value::NIL)
        } else {
            let encode_comp = |vm: &mut Vm, raw: &str| -> Value {
                if raw == "*" {
                    vm.heap.symbols.intern(":WILD")
                } else {
                    vm.heap.alloc_str(raw)
                }
            };
            match file_raw.rfind('.') {
                Some(dot) if dot > 0 && dot + 1 < file_raw.len() => (
                    encode_comp(self, &file_raw[..dot]),
                    encode_comp(self, &file_raw[dot + 1..]),
                ),
                _ => (encode_comp(self, file_raw), Value::NIL),
            }
        };
        self.alloc_pathname(false, [Value::NIL, Value::NIL, dir_val, name_val, type_val, Value::NIL])
    }

    pub(crate) fn pathname_comp_to_str(&self, v: Value, logical: bool) -> Option<String> {
        if v.is_nil() {
            return None;
        }
        if let Some(sr) = v.as_symbol_raw() {
            return match self.heap.symbols.name(SymbolId(sr)) {
                "WILD" => Some("*".to_string()),
                "WILD-INFERIORS" => Some("**".to_string()),
                "UP" | "BACK" => Some("..".to_string()),
                "NEWEST" => logical.then(|| "NEWEST".to_string()),
                "UNSPECIFIC" => None,
                other => Some(other.to_string()),
            };
        }
        if let Some(n) = self.heap.get_int(v) {
            return Some(n.to_string());
        }
        self.heap.get_str(v)
    }

    pub(crate) fn pathname_is_printable_readably(&self, val: Value) -> bool {
        let Some([host, dev, dir, name, ty, ver]) = self.pathname_slots(val) else {
            return false;
        };
        let logical = self.is_logical_pathname_val(val);
        let is_sym = |v: Value, target: &str| {
            v.as_symbol_raw()
                .is_some_and(|sr| self.heap.symbols.name(SymbolId(sr)) == target)
        };
        let valid_comp = |v: Value, is_dir_seg: bool, is_ty: bool| -> bool {
            if v.is_nil() || is_sym(v, "WILD") || (is_dir_seg && is_sym(v, "WILD-INFERIORS")) {
                return true;
            }
            if is_dir_seg && !logical && (is_sym(v, "UP") || is_sym(v, "BACK")) {
                return true;
            }
            if let Some(s) = self.heap.get_str(v) {
                if s.is_empty() || s == "*" || s == "**" {
                    return false;
                }
                if logical {
                    if s.bytes().any(|b| b.is_ascii_lowercase())
                        || s.contains(';')
                        || s.contains(':')
                        || s.contains('.')
                    {
                        return false;
                    }
                } else if is_dir_seg {
                    if s.contains('/') || s == "." || s == ".." {
                        return false;
                    }
                } else if is_ty {
                    if s.contains('/') || s.contains('.') {
                        return false;
                    }
                } else if s.contains('/') {
                    return false;
                }
                return true;
            }
            false
        };
        if !logical {
            if !host.is_nil() || !dev.is_nil() || !ver.is_nil() {
                return false;
            }
            if let Some(ns) = self.pathname_to_namestring(val)
                && let Some((h_raw, _)) = ns.split_once(':')
                && !h_raw.contains('/')
                && self.logical_hosts.contains_key(&h_raw.to_ascii_uppercase())
            {
                return false;
            }
        } else {
            let Some(hs) = self.heap.get_str(host) else {
                return false;
            };
            if hs.bytes().any(|b| b.is_ascii_lowercase())
                || !self.logical_hosts.contains_key(&hs.to_ascii_uppercase())
            {
                return false;
            }
            if !is_sym(dev, "UNSPECIFIC") {
                return false;
            }
            if !ver.is_nil()
                && !is_sym(ver, "WILD")
                && !is_sym(ver, "NEWEST")
                && self.heap.get_int(ver).is_none_or(|n| n <= 0)
            {
                return false;
            }
        }
        if !dir.is_nil() {
            let Ok(segs) = self.heap.list_to_vec(dir) else {
                return false;
            };
            if segs.len() <= 1 || (!is_sym(segs[0], "ABSOLUTE") && !is_sym(segs[0], "RELATIVE")) {
                return false;
            }
            for &seg in &segs[1..] {
                if !valid_comp(seg, true, false) {
                    return false;
                }
            }
        }
        if name.is_nil() && (!ty.is_nil() || (logical && !ver.is_nil())) {
            return false;
        }
        if ty.is_nil() && logical && !ver.is_nil() {
            return false;
        }
        if !valid_comp(name, false, false) || !valid_comp(ty, false, true) {
            return false;
        }
        if !logical
            && ty.is_nil()
            && let Some(ns) = self.heap.get_str(name)
            && let Some(dot) = ns.rfind('.')
            && dot > 0
            && dot + 1 < ns.len()
        {
            return false;
        }
        true
    }

    pub(crate) fn pathname_to_namestring(&self, v: Value) -> Option<String> {
        let [host, _dev, dir, name, ty, ver] = self.pathname_slots(v)?;
        let logical = self.is_logical_pathname_val(v);
        let mut out = String::new();
        if logical && let Some(h) = self.heap.get_str(host) {
            out.push_str(&h);
            out.push(':');
        }
        if !dir.is_nil()
            && let Ok(segs) = self.heap.list_to_vec(dir)
            && !segs.is_empty()
        {
            let is_abs = segs[0]
                .as_symbol_raw()
                .is_some_and(|sr| self.heap.symbols.name(SymbolId(sr)) == "ABSOLUTE");
            if logical {
                if !is_abs {
                    out.push(';');
                }
                for &seg in &segs[1..] {
                    if let Some(s) = self.pathname_comp_to_str(seg, true) {
                        out.push_str(&s);
                        out.push(';');
                    }
                }
            } else {
                if is_abs {
                    out.push('/');
                }
                for &seg in &segs[1..] {
                    if let Some(s) = self.pathname_comp_to_str(seg, false) {
                        out.push_str(&s);
                        out.push('/');
                    }
                }
            }
        }
        if let Some(n) = self.pathname_comp_to_str(name, logical) {
            out.push_str(&n);
        }
        if let Some(t) = self.pathname_comp_to_str(ty, logical) {
            out.push('.');
            out.push_str(&t);
        }
        if logical && let Some(vs) = self.pathname_comp_to_str(ver, true) {
            out.push('.');
            out.push_str(&vs);
        }
        Some(out)
    }

    pub(crate) fn pathname_from_designator(&mut self, val: Value) -> Result<Value, ControlSignal> {
        if self.is_pathname_val(val) {
            return Ok(val);
        }
        if self.is_real_str(val)
            && let Some(s) = self.heap.get_str(val)
        {
            return Ok(self.parse_pathname_str(&s));
        }
        if let Some((1, idx)) = val.as_vector() {
            if let Some(&orig_pn) = self.file_stream_pathnames.get(&idx) {
                return Ok(orig_pn);
            }
            if let Some((path, _)) = self.file_streams.get(&idx) {
                let s = path.to_string_lossy().into_owned();
                return Ok(self.parse_pathname_str(&s));
            }
        }
        let exp = self.heap.symbols.intern_cl("PATHNAME");
        Err(self.make_type_error_with_expected(val, exp, "Expected pathname designator"))
    }

    pub(crate) fn resolve_dpd_pathname(&mut self) -> Value {
        let cl_pkg = self.heap.symbols.cl_pkg;
        if let Some((sym, _)) = self
            .heap
            .symbols
            .find_symbol_with_status(cl_pkg, "*DEFAULT-PATHNAME-DEFAULTS*")
        {
            let v = self.heap.symbols.get(sym).value;
            if self.is_pathname_val(v) {
                return v;
            }
            if let Some(s) = self.heap.get_str(v) {
                return self.parse_pathname_str(&s);
            }
        }
        self.alloc_pathname(false, [Value::NIL; 6])
    }

    pub(crate) fn merge_pathnames_val(
        &mut self,
        pn_desig: Value,
        def_opt: Option<Value>,
        def_ver_opt: Option<Value>,
    ) -> Result<Value, ControlSignal> {
        let pn = self.pathname_from_designator(pn_desig)?;
        let def = match def_opt {
            Some(d) => self.pathname_from_designator(d)?,
            None => self.resolve_dpd_pathname(),
        };
        let default_ver = def_ver_opt.unwrap_or_else(|| self.heap.symbols.intern(":NEWEST"));
        let [ph, pdv, pdir, pname, pty, pver] = self.pathname_slots(pn).unwrap_or([Value::NIL; 6]);
        let [dh, ddv, ddir, dname, dty, dver] = self.pathname_slots(def).unwrap_or([Value::NIL; 6]);
        let host = if ph.is_nil() { dh } else { ph };
        let same_host = ph.is_nil() || self.values_equal(ph, dh);
        let logical =
            self.is_logical_pathname_val(pn) || (ph.is_nil() && self.is_logical_pathname_val(def));
        let dev = if pdv.is_nil() && same_host {
            ddv
        } else if logical && pdv.is_nil() {
            self.heap.symbols.intern(":UNSPECIFIC")
        } else {
            pdv
        };
        let dir = if pdir.is_nil() {
            ddir
        } else if let Ok(p_segs) = self.heap.list_to_vec(pdir)
            && !p_segs.is_empty()
            && p_segs[0]
                .as_symbol_raw()
                .is_some_and(|sr| self.heap.symbols.name(SymbolId(sr)) == "RELATIVE")
            && !ddir.is_nil()
            && let Ok(mut d_segs) = self.heap.list_to_vec(ddir)
        {
            d_segs.extend_from_slice(&p_segs[1..]);
            self.heap.list(&d_segs)
        } else {
            pdir
        };
        let name = if pname.is_nil() { dname } else { pname };
        let ty = if pty.is_nil() { dty } else { pty };
        let ver = if !pver.is_nil() {
            pver
        } else if pname.is_nil() && !dver.is_nil() {
            dver
        } else {
            default_ver
        };
        Ok(self.alloc_pathname(logical, [host, dev, dir, name, ty, ver]))
    }

    fn lpn_match_segments(pat: &[u8], txt: &[u8], caps: &mut Vec<String>) -> bool {
        if pat.is_empty() {
            return txt.is_empty();
        }
        if pat.starts_with(b";**;") {
            let rest_pat = &pat[4..];
            if !txt.starts_with(b";") {
                return false;
            }
            let after_semi = &txt[1..];
            caps.push(String::new());
            if Self::lpn_match_segments(rest_pat, after_semi, caps) {
                return true;
            }
            caps.pop();
            let mut ti = 0;
            while ti < after_semi.len() {
                if after_semi[ti] == b';' {
                    let captured = String::from_utf8_lossy(&after_semi[..ti]).into_owned();
                    caps.push(captured);
                    if Self::lpn_match_segments(rest_pat, &after_semi[ti + 1..], caps) {
                        return true;
                    }
                    caps.pop();
                }
                ti += 1;
            }
            return false;
        }
        if pat.starts_with(b"**") {
            let rest_pat = &pat[2..];
            for split in (0..=txt.len()).rev() {
                let captured = String::from_utf8_lossy(&txt[..split]).into_owned();
                caps.push(captured);
                if Self::lpn_match_segments(rest_pat, &txt[split..], caps) {
                    return true;
                }
                caps.pop();
            }
            return false;
        }
        if pat[0] == b'*' {
            let rest_pat = &pat[1..];
            let max_span = txt.iter().position(|&b| b == b';').unwrap_or(txt.len());
            for split in (0..=max_span).rev() {
                let captured = String::from_utf8_lossy(&txt[..split]).into_owned();
                caps.push(captured);
                if Self::lpn_match_segments(rest_pat, &txt[split..], caps) {
                    return true;
                }
                caps.pop();
            }
            return false;
        }
        if txt.is_empty() || !pat[0].eq_ignore_ascii_case(&txt[0]) {
            return false;
        }
        Self::lpn_match_segments(&pat[1..], &txt[1..], caps)
    }

    fn apply_lpn_rule(&self, from_pat: &str, to_pat: &str, full_lpn: &str) -> Option<String> {
        let target_text = if from_pat.contains(':') {
            full_lpn
        } else {
            full_lpn.split_once(':').map_or(full_lpn, |(_, rest)| rest)
        };
        let pat_up = from_pat.to_ascii_uppercase();
        let txt_up = target_text.to_ascii_uppercase();
        let mut caps = Vec::new();
        if !Self::lpn_match_segments(pat_up.as_bytes(), txt_up.as_bytes(), &mut caps) {
            return None;
        }
        let target_is_logical = to_pat
            .split_once(':')
            .is_some_and(|(h, _)| self.logical_hosts.contains_key(&h.to_ascii_uppercase()));
        let mut out = String::with_capacity(to_pat.len() + 32);
        let tb = to_pat.as_bytes();
        let mut i = 0usize;
        let mut cap_idx = 0usize;
        while i < tb.len() {
            if tb[i..].starts_with(b"/**/") {
                let cap = caps.get(cap_idx).map_or("", String::as_str);
                cap_idx += 1;
                out.push('/');
                if !cap.is_empty() {
                    let seg = if target_is_logical {
                        cap.to_string()
                    } else {
                        cap.to_ascii_lowercase().replace(';', "/")
                    };
                    out.push_str(seg.trim_matches('/'));
                    out.push('/');
                }
                i += 4;
            } else if tb[i..].starts_with(b"**") {
                let cap = caps.get(cap_idx).map_or("", String::as_str);
                cap_idx += 1;
                if target_is_logical {
                    out.push_str(cap);
                } else {
                    out.push_str(&cap.to_ascii_lowercase().replace(';', "/"));
                }
                i += 2;
            } else if tb[i] == b'*' {
                let cap = caps.get(cap_idx).map_or("", String::as_str);
                cap_idx += 1;
                if target_is_logical {
                    out.push_str(cap);
                } else {
                    out.push_str(&cap.to_ascii_lowercase().replace(';', "/"));
                }
                i += 1;
            } else {
                let ch = to_pat[i..].chars().next().unwrap_or('\0');
                out.push(ch);
                i += ch.len_utf8();
            }
        }
        Some(out)
    }

    pub(crate) fn translate_logical_pathname_val(
        &mut self,
        desig: Value,
    ) -> Result<Value, ControlSignal> {
        let pn = self.pathname_from_designator(desig)?;
        if !self.is_logical_pathname_val(pn) {
            return Ok(pn);
        }
        let [host_v, _dev_v, dir_v, name_v, type_v, _ver_v] =
            self.pathname_slots(pn).unwrap_or([Value::NIL; 6]);
        let host_up = self
            .heap
            .get_str(host_v)
            .unwrap_or_default()
            .to_ascii_uppercase();
        if let Some(rules) = self.logical_hosts.get(&host_up).cloned()
            && !rules.is_empty()
        {
            let full_lpn = self.pathname_to_namestring(pn).unwrap_or_default();
            for (from_pat, to_pat) in rules {
                if let Some(translated) = self.apply_lpn_rule(&from_pat, &to_pat, &full_lpn) {
                    return Ok(self.parse_pathname_str(&translated));
                }
            }
        }
        let dpd_pn = self.resolve_dpd_pathname();
        let dpd_str = self.pathname_to_namestring(dpd_pn).unwrap_or_default();
        let base_path = std::path::Path::new(&dpd_str);
        let base_dir: std::path::PathBuf = if host_up == "CLTEST" {
            let direct_sb = base_path.join("sandbox");
            if direct_sb.is_dir() {
                direct_sb
            } else if let Some(p_sb) = base_path.parent().map(|p| p.join("sandbox"))
                && p_sb.is_dir()
            {
                p_sb
            } else {
                std::path::PathBuf::from("sandbox")
            }
        } else if host_up == "CLTESTROOT" {
            if base_path.file_name().is_some_and(|n| n == "files")
                && let Some(p) = base_path.parent()
                && p.join("gclload1.lsp").exists()
            {
                p.to_path_buf()
            } else {
                base_path.to_path_buf()
            }
        } else {
            base_path.to_path_buf()
        };
        let mut out_path = base_dir;
        if !dir_v.is_nil()
            && let Ok(segs) = self.heap.list_to_vec(dir_v)
        {
            for &seg in segs.iter().skip(1) {
                if let Some(s) = self.pathname_comp_to_str(seg, true) {
                    out_path.push(s.to_ascii_lowercase());
                }
            }
        }
        let mut out_str = out_path.to_string_lossy().into_owned();
        if !out_str.ends_with('/') && !out_str.is_empty() {
            out_str.push('/');
        }
        let low_name = self
            .pathname_comp_to_str(name_v, true)
            .map(|s| s.to_ascii_lowercase());
        let low_type = self
            .pathname_comp_to_str(type_v, true)
            .map(|s| s.to_ascii_lowercase());
        if let Some(n) = low_name {
            out_str.push_str(&n);
        }
        if let Some(t) = low_type {
            out_str.push('.');
            out_str.push_str(&t);
        }
        Ok(self.parse_pathname_str(&out_str))
    }

    fn init_package_var(&mut self) {
        let cl_pkg = self.heap.symbols.cl_pkg;
        let sym_id = self.heap.symbols.intern_in(cl_pkg, "*PACKAGE*");
        let cur_pkg_val = self.package_value(self.heap.symbols.cl_user_pkg);
        let entry = self.heap.symbols.get_mut(sym_id);
        entry.is_special = true;
        entry.value = cur_pkg_val;
        self.star_package_sym = Some(sym_id);
    }

    pub(crate) fn package_value(&mut self, pkg_id: rucl_core::PackageId) -> Value {
        let idx = pkg_id.0 as usize;
        if let Some(&cached) = self.package_values.get(idx)
            && !cached.is_nil()
        {
            return cached;
        }
        if self.package_values.len() <= idx {
            self.package_values.resize(idx + 1, Value::NIL);
        }
        let pkg_name = self.heap.symbols.package_name(pkg_id).to_string();
        let name_val = self.heap.alloc_str(&pkg_name);
        let id_val = Value::from_fixnum(i64::from(pkg_id.0));
        let inst = self
            .heap
            .alloc_instance(self.package_class_id, vec![name_val, id_val]);
        self.package_values[idx] = inst;
        inst
    }

    pub(crate) fn resolve_package_id(&self, designator: Value) -> Option<rucl_core::PackageId> {
        if let Some((cid, _)) = designator.as_instance()
            && cid == self.package_class_id
            && let Some(id_val) = self.heap.instance_slot(designator, 1)
            && let Some(raw_id) = id_val.as_fixnum()
        {
            return Some(rucl_core::PackageId(raw_id as u32));
        }
        if let Some(s) = self.heap.get_str(designator) {
            return self.heap.symbols.find_package(&s);
        }
        if let Some(sym_raw) = designator.as_symbol_raw() {
            let sym = SymbolId(sym_raw);
            if sym_raw == 0 {
                return None;
            }
            let name = self.heap.symbols.name(sym);
            return self.heap.symbols.find_package(name);
        }
        if let Some(ch) = designator.as_char() {
            let mut buf = [0u8; 4];
            let s = ch.encode_utf8(&mut buf);
            return self.heap.symbols.find_package(s);
        }
        None
    }

    pub(crate) fn current_package_id(&self) -> rucl_core::PackageId {
        if let Some(sp_sym) = self.star_package_sym {
            let val = self.heap.symbols.get(sp_sym).value;
            if val != Value::UNBOUND
                && let Some(pid) = self.resolve_package_id(val)
            {
                return pid;
            }
        }
        self.heap.symbols.current_pkg
    }

    pub(crate) fn symbol_status_val(&mut self, status: Option<rucl_core::SymbolStatus>) -> Value {
        match status {
            Some(rucl_core::SymbolStatus::Internal) => self.heap.symbols.intern(":INTERNAL"),
            Some(rucl_core::SymbolStatus::External) => self.heap.symbols.intern(":EXTERNAL"),
            Some(rucl_core::SymbolStatus::Inherited) => self.heap.symbols.intern(":INHERITED"),
            None => Value::NIL,
        }
    }

    pub(crate) fn resolve_opt_package(
        &self,
        opt_arg: Option<&Value>,
        form: Value,
    ) -> Result<rucl_core::PackageId, ControlSignal> {
        match opt_arg {
            None => Ok(self.current_package_id()),
            Some(&val) => self.resolve_package_id(val).ok_or_else(|| {
                self.make_error(
                    "PACKAGE-ERROR",
                    &format!("Package {} not found", self.heap.prin1(val)),
                    form,
                )
            }),
        }
    }

    pub(crate) fn string_designator_exact(&self, val: Value) -> Result<String, ControlSignal> {
        if self.is_real_str(val)
            && let Some(s) = self.heap.get_str(val)
        {
            return Ok(s);
        }
        if let Some(sym_raw) = val.as_symbol_raw() {
            return Ok(self.heap.symbols.name(SymbolId(sym_raw)).to_string());
        }
        if let Some(ch) = val.as_char() {
            return Ok(ch.to_string());
        }
        Err(self.make_error(
            "TYPE-ERROR",
            "Expected string designator (string, symbol, or character)",
            val,
        ))
    }

    pub(crate) fn collect_designator_names(
        &self,
        val: Value,
    ) -> Result<Vec<String>, ControlSignal> {
        if val.is_nil() {
            return Ok(Vec::new());
        }
        if val.as_cons().is_some() {
            let items = self
                .heap
                .list_to_vec(val)
                .map_err(|m| self.make_error("TYPE-ERROR", &m, val))?;
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(self.string_designator_exact(item)?);
            }
            return Ok(out);
        }
        Ok(vec![self.string_designator_exact(val)?])
    }

    pub(crate) fn collect_symbol_ids(&self, val: Value) -> Result<Vec<SymbolId>, ControlSignal> {
        if val.is_nil() {
            return Ok(Vec::new());
        }
        if val.as_cons().is_some() {
            let items = self
                .heap
                .list_to_vec(val)
                .map_err(|m| self.make_error("TYPE-ERROR", &m, val))?;
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                let sym_raw = item
                    .as_symbol_raw()
                    .ok_or_else(|| self.make_error("TYPE-ERROR", "Expected SYMBOL", item))?;
                out.push(SymbolId(sym_raw));
            }
            return Ok(out);
        }
        let sym_raw = val.as_symbol_raw().ok_or_else(|| {
            self.make_error("TYPE-ERROR", "Expected SYMBOL or list of SYMBOLs", val)
        })?;
        Ok(vec![SymbolId(sym_raw)])
    }

    fn doc_key(&self, obj: Value, doc_type: Value) -> Option<(u64, u32)> {
        let ty = self.designator_str(doc_type);
        match ty.as_str() {
            "FUNCTION" => {
                if let Some((is_setf, sym)) = self.parse_fn_specifier(obj) {
                    Some((if is_setf { 2 } else { 1 }, sym.0))
                } else if let Some((0, c_idx)) = obj.as_function() {
                    Some((7, c_idx))
                } else {
                    None
                }
            }
            "VARIABLE" => obj.as_symbol_raw().map(|s| (0, s)),
            "TYPE" | "STRUCTURE" => obj.as_symbol_raw().map(|s| (3, s)),
            "SETF" => obj.as_symbol_raw().map(|s| (4, s)),
            "COMPILER-MACRO" => obj.as_symbol_raw().map(|s| (5, s)),
            "T" => self.resolve_package_id(obj).map(|p| (6, p.0)),
            _ => None,
        }
    }

    pub(crate) fn get_documentation(&self, obj: Value, doc_type: Value) -> Option<String> {
        let key = self.doc_key(obj, doc_type)?;
        if let Some(doc) = self.docstrings.get(&key) {
            return Some(doc.clone());
        }
        if key.0 == 1
            && let Some((0, c_idx)) = self
                .heap
                .symbols
                .get(SymbolId(key.1))
                .function
                .as_function()
        {
            return self.closures[c_idx as usize].docstring.clone();
        }
        if key.0 == 7 {
            return self.closures[key.1 as usize].docstring.clone();
        }
        None
    }

    pub(crate) fn set_documentation(&mut self, obj: Value, doc_type: Value, doc: Option<String>) {
        let Some(key) = self.doc_key(obj, doc_type) else {
            return;
        };
        if let Some(ref s) = doc {
            self.docstrings.insert(key, s.clone());
        } else {
            self.docstrings.remove(&key);
        }
        if key.0 == 1
            && let Some((0, c_idx)) = self
                .heap
                .symbols
                .get(SymbolId(key.1))
                .function
                .as_function()
        {
            self.closures[c_idx as usize].docstring = doc;
        } else if key.0 == 7 {
            self.closures[key.1 as usize].docstring = doc;
        }
    }

    pub(crate) fn make_type_error_with_expected(
        &mut self,
        datum: Value,
        expected: Value,
        msg: &str,
    ) -> ControlSignal {
        let te_sym_raw = self.heap.symbols.intern_cl("TYPE-ERROR").as_symbol_raw().unwrap();
        let te_sym = SymbolId(te_sym_raw);
        if let Some(&cid) = self.class_by_name.get(&te_sym) {
            let meta = self.classes[cid.0 as usize].clone();
            let mut slot_vals: Vec<Value> = meta.slots.iter().map(|(_, _, dv)| *dv).collect();
            for (i, (slot_sym, _, _)) in meta.slots.iter().enumerate() {
                match self.heap.symbols.name(*slot_sym) {
                    "DATUM" => slot_vals[i] = datum,
                    "EXPECTED-TYPE" => slot_vals[i] = expected,
                    _ => {}
                }
            }
            let inst = self.heap.alloc_instance(cid, slot_vals);
            return ControlSignal::Condition(ConditionReport {
                condition_type: "TYPE-ERROR".to_string(),
                message: msg.to_string(),
                form: self.heap.prin1(datum),
                restarts: self.active_restarts.clone(),
                instance: inst,
                handlers_invoked: false,
                datum_raw: datum.0,
            });
        }
        self.make_error("TYPE-ERROR", msg, datum)
    }

    pub(crate) fn make_unbound_slot_error(&mut self, inst: Value, slot_name: Value) -> ControlSignal {
        let us_sym_raw = self
            .heap
            .symbols
            .intern_cl("UNBOUND-SLOT")
            .as_symbol_raw()
            .unwrap();
        let us_sym = SymbolId(us_sym_raw);
        if let Some(&cid) = self.class_by_name.get(&us_sym) {
            let meta = self.classes[cid.0 as usize].clone();
            let mut slot_vals: Vec<Value> = meta.slots.iter().map(|(_, _, dv)| *dv).collect();
            for (i, (slot_sym, _, _)) in meta.slots.iter().enumerate() {
                match self.heap.symbols.name(*slot_sym) {
                    "NAME" => slot_vals[i] = slot_name,
                    "INSTANCE" => slot_vals[i] = inst,
                    _ => {}
                }
            }
            let cond_inst = self.heap.alloc_instance(cid, slot_vals);
            return ControlSignal::Condition(ConditionReport {
                condition_type: "UNBOUND-SLOT".to_string(),
                message: format!("The slot {} is unbound in the object {}", self.heap.prin1(slot_name), self.heap.prin1(inst)),
                form: self.heap.prin1(slot_name),
                restarts: self.active_restarts.clone(),
                instance: cond_inst,
                handlers_invoked: false,
                datum_raw: slot_name.0,
            });
        }
        self.make_error("UNBOUND-SLOT", "Slot is unbound", slot_name)
    }

    fn eval_class_initargs(
        &mut self,
        meta: &ClassMeta,
        kw_args: &[Value],
    ) -> Result<Vec<Value>, ControlSignal> {
        if !kw_args.len().is_multiple_of(2) {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                "Odd number of keyword/initarg arguments",
                Value::NIL,
            ));
        }
        let mut slot_vals = Vec::with_capacity(meta.slots.len());
        let mut init_env = LexicalEnv::new();
        for (idx, &(slot_sym, initarg_opt, default_val)) in meta.slots.iter().enumerate() {
            let ias: &[SymbolId] = meta
                .slot_initargs
                .get(idx)
                .map_or(&[], Vec::as_slice);
            let mut found = None;
            for pair in kw_args.chunks(2) {
                if pair.len() == 2
                    && let Some(kr) = pair[0].as_symbol_raw()
                {
                    let ks = SymbolId(kr);
                    if ias.contains(&ks) || initarg_opt == Some(ks) {
                        found = Some(pair[1]);
                        break;
                    }
                }
            }
            let owner_opt = meta.slot_class_owner.get(idx).copied().flatten();
            if let Some(owner_cid) = owner_opt {
                if let Some(v) = found {
                    self.classes[owner_cid.0 as usize]
                        .class_slot_values
                        .insert(slot_sym, v);
                } else if !self.classes[owner_cid.0 as usize]
                    .class_slot_values
                    .contains_key(&slot_sym)
                {
                    let val = if let Some((_, d_thunk)) = meta
                        .default_initargs
                        .iter()
                        .find(|(dk, _)| ias.contains(dk) || initarg_opt == Some(*dk))
                    {
                        self.apply_function(*d_thunk, &[], &mut init_env)?
                    } else if let Some(Some(thunk)) = meta.slot_initfuncs.get(idx).copied() {
                        self.apply_function(thunk, &[], &mut init_env)?
                    } else {
                        default_val
                    };
                    if val != Value::UNBOUND {
                        self.classes[owner_cid.0 as usize]
                            .class_slot_values
                            .insert(slot_sym, val);
                    }
                }
                slot_vals.push(Value::UNBOUND);
            } else {
                let val = if let Some(v) = found {
                    v
                } else if let Some((_, d_thunk)) = meta
                    .default_initargs
                    .iter()
                    .find(|(dk, _)| ias.contains(dk) || initarg_opt == Some(*dk))
                {
                    self.apply_function(*d_thunk, &[], &mut init_env)?
                } else if let Some(Some(thunk)) = meta.slot_initfuncs.get(idx).copied() {
                    self.apply_function(thunk, &[], &mut init_env)?
                } else {
                    default_val
                };
                slot_vals.push(val);
            }
        }
        Ok(slot_vals)
    }

    pub(crate) fn signal_condition_datum(&mut self, args: &[Value], form: Value) -> ControlSignal {
        if let Some(&first) = args.first() {
            if let Some((cid, _)) = self.instance_class_and_idx(first) {
                let cond_cid_opt = self
                    .heap
                    .symbols
                    .find_in(self.heap.symbols.cl_pkg, "CONDITION")
                    .and_then(|s| self.class_by_name.get(&s).copied());
                let is_cond = cond_cid_opt
                    .is_some_and(|ccid| cid == ccid || self.classes[cid.0 as usize].cpl.contains(&ccid));
                if !is_cond || args.len() > 1 {
                    return self.make_error(
                        "TYPE-ERROR",
                        "Invalid condition object or extra arguments in signal",
                        first,
                    );
                }
                let cond_name = self.heap.symbols.name(self.classes[cid.0 as usize].name).to_string();
                let msg = self.format_condition_str(first).unwrap_or_else(|| cond_name.clone());
                return ControlSignal::Condition(ConditionReport {
                    condition_type: cond_name,
                    message: msg,
                    form: self.heap.prin1(form),
                    restarts: self.active_restarts.clone(),
                    instance: first,
                    handlers_invoked: false,
                    datum_raw: Value::UNBOUND.0,
                });
            }
            if self.is_real_str(first)
                && let Some(fmt_str) = self.heap.get_str(first)
            {
                let msg = match self.format_control(&fmt_str, &args[1..]) {
                    Ok((m, _, _)) => m,
                    Err(sig) => return sig,
                };
                return self.make_error("SIMPLE-ERROR", &msg, form);
            }
            if let Some(sym_raw) = first.as_symbol_raw() {
                let sym = SymbolId(sym_raw);
                let cond_name = self.heap.symbols.name(sym).to_string();
                let mut formatted_msg: Option<String> = None;
                let mut fmt_ctrl: Option<String> = None;
                let mut fmt_args: Vec<Value> = Vec::new();
                for pair in args[1..].chunks(2) {
                    if pair.len() == 2
                        && let Some(k_raw) = pair[0].as_symbol_raw()
                    {
                        let k_name = self.heap.symbols.name(SymbolId(k_raw));
                        if k_name == "FORMAT-CONTROL" {
                            fmt_ctrl = self.heap.get_str(pair[1]);
                        } else if k_name == "FORMAT-ARGUMENTS" {
                            fmt_args = self.heap.list_to_vec(pair[1]).unwrap_or_default();
                        }
                    }
                }
                if let Some(ctrl) = fmt_ctrl {
                    let out = match self.format_control(&ctrl, &fmt_args) {
                        Ok((o, _, _)) => o,
                        Err(sig) => return sig,
                    };
                    formatted_msg = Some(out);
                }
                if let Some(&class_id) = self.class_by_name.get(&sym) {
                    let meta = self.classes[class_id.0 as usize].clone();
                    let slot_vals = match self.eval_class_initargs(&meta, &args[1..]) {
                        Ok(vals) => vals,
                        Err(sig) => return sig,
                    };
                    let inst = self.heap.alloc_instance(class_id, slot_vals);
                    return ControlSignal::Condition(ConditionReport {
                        condition_type: cond_name.clone(),
                        message: formatted_msg.unwrap_or(cond_name),
                        form: self.heap.prin1(form),
                        restarts: self.active_restarts.clone(),
                        instance: inst,
                        handlers_invoked: false,
                        datum_raw: Value::UNBOUND.0,
                    });
                }
                return self.make_error(
                    &cond_name,
                    &formatted_msg.unwrap_or_else(|| cond_name.clone()),
                    form,
                );
            }
            let msg = self.heap.princ(first);
            return self.make_error("SIMPLE-ERROR", &msg, form);
        }
        self.make_error("SIMPLE-ERROR", "Error signaled", form)
    }

    pub(crate) fn assert_signal_with_continue(
        &mut self,
        form: Value,
        expr_or_datum: Result<&[Value], Value>,
    ) -> Result<bool, ControlSignal> {
        let saved_active_len = self.active_restarts.len();
        let saved_stack_len = self.restart_stack.len();
        let id = self.next_restart_id;
        self.next_restart_id += 1;
        let cont_sym = self
            .heap
            .symbols
            .intern_in(self.heap.symbols.cl_pkg, "CONTINUE");
        let stub_fn = self.alloc_closure_from_parts(None, LambdaList::default(), vec![Value::NIL]);
        self.active_restarts.push(RestartOption {
            name: "CONTINUE".to_string(),
            description: "Retry assertion".to_string(),
        });
        self.restart_stack.push(ActiveRestart {
            id,
            name: Some(cont_sym),
            report: "Retry assertion".to_string(),
            unwinds: true,
            func: stub_fn,
            test_fn: None,
            associated_conditions: Vec::new(),
        });
        let sig_res = match expr_or_datum {
            Err(expr) => {
                let msg = format!("The assertion {} failed.", self.heap.prin1(expr));
                match self.make_error("SIMPLE-ERROR", &msg, form) {
                    ControlSignal::Condition(rep) => {
                        self.debug_unwinding = false;
                        self.maybe_debug_condition(rep).map(|_| ())
                    }
                    other => Err(other),
                }
            }
            Ok(datum_args) => self.dispatch_error_datum(datum_args, form),
        };
        self.active_restarts.truncate(saved_active_len);
        self.restart_stack.truncate(saved_stack_len);
        match sig_res {
            Ok(()) => Ok(false),
            Err(ControlSignal::InvokeRestart { restart_id, .. }) if restart_id == id => Ok(true),
            Err(other) => Err(other),
        }
    }

    fn eval_assert(
        &mut self,
        tail: Value,
        env: &mut LexicalEnv,
        form: Value,
    ) -> Result<Value, ControlSignal> {
        let parts = self
            .heap
            .list_to_vec(tail)
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
        if parts.is_empty() {
            return Err(self.make_error("PROGRAM-ERROR", "ASSERT requires test-form", form));
        }
        loop {
            let test_val = self.eval(parts[0], env)?;
            if test_val.is_truthy() {
                return Ok(Value::NIL);
            }
            let retry = if parts.len() <= 2 {
                self.assert_signal_with_continue(form, Err(parts[0]))?
            } else {
                let mut datum_args = Vec::with_capacity(parts.len() - 2);
                for &expr in &parts[2..] {
                    datum_args.push(self.eval(expr, env)?);
                }
                self.assert_signal_with_continue(form, Ok(&datum_args))?
            };
            if !retry {
                return Ok(Value::NIL);
            }
        }
    }

    fn eval_do_symbols(
        &mut self,
        tail: Value,
        env: &mut LexicalEnv,
        mode: DoSymbolsMode,
        form: Value,
    ) -> Result<Value, ControlSignal> {
        let Some(c0) = tail.as_cons() else {
            return Err(self.make_error("PROGRAM-ERROR", "DO-SYMBOLS missing header", form));
        };
        let header = self.heap.conses.car(c0);
        let body = self.heap.conses.cdr(c0);
        let h_items = self
            .heap
            .list_to_vec(header)
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, header))?;
        let Some(var_sym) = h_items
            .first()
            .and_then(|v| v.as_symbol_raw())
            .map(SymbolId)
        else {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                "DO-SYMBOLS header needs symbol var",
                header,
            ));
        };
        let (syms, result_form): (Vec<SymbolId>, Option<Value>) = match mode {
            DoSymbolsMode::All => (
                self.heap.symbols.all_interned_symbols(),
                h_items.get(1).copied(),
            ),
            DoSymbolsMode::Package | DoSymbolsMode::External => {
                let pkg_id = match h_items.get(1) {
                    Some(&pkg_expr) => {
                        let pkg_val = self.eval(pkg_expr, env)?;
                        self.resolve_package_id(pkg_val).ok_or_else(|| {
                            self.make_error("PACKAGE-ERROR", "Package not found", pkg_val)
                        })?
                    }
                    None => self.current_package_id(),
                };
                let syms = if mode == DoSymbolsMode::External {
                    self.heap.symbols.package_external_symbols(pkg_id)
                } else {
                    self.heap.symbols.package_symbols(pkg_id)
                };
                (syms, h_items.get(2).copied())
            }
        };
        let saved_vars_len = env.vars.len();
        let cell = Rc::new(RefCell::new(Value::NIL));
        env.vars.push((var_sym, Rc::clone(&cell)));
        for sym_id in syms {
            *cell.borrow_mut() = Value::from_symbol_raw(sym_id.0);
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
        *cell.borrow_mut() = Value::NIL;
        let res = if let Some(rf) = result_form {
            self.eval(rf, env)
        } else {
            Ok(Value::NIL)
        };
        env.vars.truncate(saved_vars_len);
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
        let existed = self.heap.symbols.find_package(&pkg_name).is_some();
        let pkg_id = self.heap.symbols.make_package(&pkg_name, &[], &[cl_pkg]);

        let mut nicknames = Vec::new();
        let mut shadows = Vec::new();
        let mut shadowing_imports: Vec<(String, Vec<String>)> = Vec::new();
        let mut has_use = false;
        let mut use_names = Vec::new();
        let mut imports: Vec<(String, Vec<String>)> = Vec::new();
        let mut interns = Vec::new();
        let mut exports = Vec::new();

        for &opt in &parts[1..] {
            if let Ok(opt_items) = self.heap.list_to_vec(opt)
                && !opt_items.is_empty()
            {
                let head = self.designator_str(opt_items[0]);
                match head.as_str() {
                    "NICKNAMES" => {
                        for &x in &opt_items[1..] {
                            nicknames.push(self.designator_str(x));
                        }
                    }
                    "DOCUMENTATION" => {
                        if let Some(&doc_val) = opt_items.get(1)
                            && let Some(doc_str) = self.heap.get_str(doc_val)
                        {
                            self.docstrings.insert((6, pkg_id.0), doc_str);
                        }
                    }
                    "SHADOW" => {
                        for &s in &opt_items[1..] {
                            shadows.push(self.string_designator_exact(s)?);
                        }
                    }
                    "SHADOWING-IMPORT-FROM" => {
                        if let Some(&src) = opt_items.get(1) {
                            let src_name = self.designator_str(src);
                            let mut syms = Vec::with_capacity(opt_items.len().saturating_sub(2));
                            for &s in &opt_items[2..] {
                                syms.push(self.string_designator_exact(s)?);
                            }
                            shadowing_imports.push((src_name, syms));
                        }
                    }
                    "USE" => {
                        has_use = true;
                        for &u in &opt_items[1..] {
                            use_names.push(self.designator_str(u));
                        }
                    }
                    "IMPORT-FROM" => {
                        if let Some(&src) = opt_items.get(1) {
                            let src_name = self.designator_str(src);
                            let mut syms = Vec::with_capacity(opt_items.len().saturating_sub(2));
                            for &s in &opt_items[2..] {
                                syms.push(self.string_designator_exact(s)?);
                            }
                            imports.push((src_name, syms));
                        }
                    }
                    "INTERN" => {
                        for &s in &opt_items[1..] {
                            interns.push(self.string_designator_exact(s)?);
                        }
                    }
                    "EXPORT" => {
                        for &s in &opt_items[1..] {
                            exports.push(self.string_designator_exact(s)?);
                        }
                    }
                    _ => {}
                }
            }
        }

        if !nicknames.is_empty() {
            self.heap.symbols.add_nicknames(pkg_id, &nicknames);
        }
        for s_name in shadows {
            self.heap.symbols.shadow_in(pkg_id, &s_name);
        }
        for (src_name, sym_names) in shadowing_imports {
            self.apply_import_from(pkg_id, &src_name, &sym_names, true, form)?;
        }
        if has_use {
            let mut uses = Vec::with_capacity(use_names.len());
            for u_name in use_names {
                if let Some(u_id) = self.heap.symbols.find_package(&u_name)
                    && !uses.contains(&u_id)
                {
                    uses.push(u_id);
                }
            }
            if existed {
                for u_id in uses {
                    self.heap.symbols.use_package(pkg_id, u_id);
                }
            } else {
                self.heap.symbols.set_use_list(pkg_id, uses);
            }
        }
        for (src_name, sym_names) in imports {
            self.apply_import_from(pkg_id, &src_name, &sym_names, false, form)?;
        }
        for s_name in interns {
            self.heap.symbols.intern_in(pkg_id, &s_name);
        }
        for s_name in exports {
            let sym_id = self.heap.symbols.intern_in(pkg_id, &s_name);
            self.heap.symbols.export(pkg_id, sym_id);
        }
        Ok(self.package_value(pkg_id))
    }

    fn apply_import_from(
        &mut self,
        dst_pkg: rucl_core::PackageId,
        src_name: &str,
        sym_names: &[String],
        shadowing: bool,
        form: Value,
    ) -> Result<(), ControlSignal> {
        let src_pkg = self.heap.symbols.find_package(src_name).ok_or_else(|| {
            self.make_error(
                "PACKAGE-ERROR",
                &format!("Package {src_name} not found"),
                form,
            )
        })?;
        for s_name in sym_names {
            let sym_id = self
                .heap
                .symbols
                .find_symbol_with_status(src_pkg, s_name)
                .map_or_else(
                    || self.heap.symbols.intern_in(src_pkg, s_name),
                    |(id, _)| id,
                );
            if shadowing {
                self.heap.symbols.shadowing_import_in(dst_pkg, sym_id);
            } else {
                self.heap.symbols.import_in(dst_pkg, sym_id);
            }
        }
        Ok(())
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
            let pkg_val = self.package_value(pkg_id);
            if let Some(sp_sym) = self.star_package_sym {
                self.heap.symbols.get_mut(sp_sym).value = pkg_val;
            }
            return Ok(pkg_val);
        }
        Err(self.make_error(
            "PACKAGE-ERROR",
            &format!("The name {pkg_name} does not designate any package."),
            form,
        ))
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
        use rucl_jit::JitNativeClosure;
        let idx = self.native_closures.len() as u32;
        let jit_entry = match &nc {
            NativeClosure::Conjoin2 { p1, p2 } => JitNativeClosure {
                kind: JitNativeClosure::KIND_CONJOIN2,
                a: p1.0,
                b: p2.0,
                pad: 0,
            },
            NativeClosure::Disjoin2 { p1, p2 } => JitNativeClosure {
                kind: JitNativeClosure::KIND_DISJOIN2,
                a: p1.0,
                b: p2.0,
                pad: 0,
            },
            NativeClosure::Compose2 { outer, inner } => JitNativeClosure {
                kind: JitNativeClosure::KIND_COMPOSE2,
                a: outer.0,
                b: inner.0,
                pad: 0,
            },
            NativeClosure::Curry1 { func, arg } => JitNativeClosure {
                kind: JitNativeClosure::KIND_CURRY1,
                a: func.0,
                b: arg.0,
                pad: 0,
            },
            NativeClosure::RCurry1 { func, arg } => JitNativeClosure {
                kind: JitNativeClosure::KIND_RCURRY1,
                a: func.0,
                b: arg.0,
                pad: 0,
            },
            NativeClosure::Constantly { val } => JitNativeClosure {
                kind: JitNativeClosure::KIND_CONSTANTLY,
                a: val.0,
                b: 0,
                pad: 0,
            },
            _ => JitNativeClosure::default(),
        };
        self.native_closures.push(nc);
        self.jit_native_closures.push(jit_entry);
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

    pub(crate) fn apply_native_closure_fast(
        &mut self,
        idx: u32,
        args: &[Value],
    ) -> Result<Value, ControlSignal> {
        match &self.native_closures[idx as usize] {
            &NativeClosure::Curry1 { func, arg } => {
                if args.len() == 1 {
                    let pair = [arg, args[0]];
                    return self.call_function_fast(func, &pair);
                }
                if args.len() <= 15 {
                    let mut combined_buf = [Value::NIL; 16];
                    combined_buf[0] = arg;
                    combined_buf[1..=args.len()].copy_from_slice(args);
                    return self.call_function_fast(func, &combined_buf[..=args.len()]);
                }
                let mut combined = Vec::with_capacity(1 + args.len());
                combined.push(arg);
                combined.extend_from_slice(args);
                self.call_function_fast(func, &combined)
            }
            &NativeClosure::RCurry1 { func, arg } => {
                if args.len() == 1 {
                    let pair = [args[0], arg];
                    return self.call_function_fast(func, &pair);
                }
                if args.len() <= 15 {
                    let mut combined_buf = [Value::NIL; 16];
                    combined_buf[..args.len()].copy_from_slice(args);
                    combined_buf[args.len()] = arg;
                    return self.call_function_fast(func, &combined_buf[..=args.len()]);
                }
                let mut combined = Vec::with_capacity(args.len() + 1);
                combined.extend_from_slice(args);
                combined.push(arg);
                self.call_function_fast(func, &combined)
            }
            &NativeClosure::Compose2 { outer, inner } => {
                let first = self.call_function_fast(inner, args)?;
                self.call_function_fast(outer, &[first])
            }
            &NativeClosure::Conjoin2 { p1, p2 } => {
                let v = self.call_function_fast(p1, args)?;
                if v.is_nil() {
                    Ok(Value::NIL)
                } else {
                    self.call_function_fast(p2, args)
                }
            }
            &NativeClosure::Disjoin2 { p1, p2 } => {
                let v = self.call_function_fast(p1, args)?;
                if v.is_truthy() {
                    Ok(v)
                } else {
                    self.call_function_fast(p2, args)
                }
            }
            &NativeClosure::Constantly { val } => Ok(val),
            NativeClosure::Curry { func, fixed } => {
                let func = *func;
                let fixed = Rc::clone(fixed);
                let total = fixed.len() + args.len();
                if total <= 16 {
                    let mut combined_buf = [Value::NIL; 16];
                    combined_buf[..fixed.len()].copy_from_slice(&fixed);
                    combined_buf[fixed.len()..total].copy_from_slice(args);
                    self.call_function_fast(func, &combined_buf[..total])
                } else {
                    let mut combined = Vec::with_capacity(total);
                    combined.extend_from_slice(&fixed);
                    combined.extend_from_slice(args);
                    self.call_function_fast(func, &combined)
                }
            }
            NativeClosure::RCurry { func, fixed } => {
                let func = *func;
                let fixed = Rc::clone(fixed);
                let total = args.len() + fixed.len();
                if total <= 16 {
                    let mut combined_buf = [Value::NIL; 16];
                    combined_buf[..args.len()].copy_from_slice(args);
                    combined_buf[args.len()..total].copy_from_slice(&fixed);
                    self.call_function_fast(func, &combined_buf[..total])
                } else {
                    let mut combined = Vec::with_capacity(total);
                    combined.extend_from_slice(args);
                    combined.extend_from_slice(&fixed);
                    self.call_function_fast(func, &combined)
                }
            }
            NativeClosure::Compose { funcs } => {
                let funcs = Rc::clone(funcs);
                let Some((&last_fn, init_fns)) = funcs.split_last() else {
                    return Ok(args.first().copied().unwrap_or(Value::NIL));
                };
                let mut acc = self.call_function_fast(last_fn, args)?;
                for &f in init_fns.iter().rev() {
                    acc = self.call_function_fast(f, &[acc])?;
                }
                Ok(acc)
            }
            NativeClosure::Conjoin { preds } => {
                let preds = Rc::clone(preds);
                let mut last = Value::T;
                for &p in preds.iter() {
                    last = self.call_function_fast(p, args)?;
                    if last.is_nil() {
                        return Ok(Value::NIL);
                    }
                }
                Ok(last)
            }
            NativeClosure::Disjoin { preds } => {
                let preds = Rc::clone(preds);
                for &p in preds.iter() {
                    let v = self.call_function_fast(p, args)?;
                    if v.is_truthy() {
                        return Ok(v);
                    }
                }
                Ok(Value::NIL)
            }
            NativeClosure::ShortDefsetf { .. } | NativeClosure::LongDefsetf { .. } => Err(self
                .make_error(
                    "PROGRAM-ERROR",
                    "SETF expander is not directly callable as a function",
                    Value::NIL,
                )),
            &NativeClosure::UnimplementedAnsi(sym) => {
                let name = self.heap.symbols.name(sym).to_string();
                Err(self.make_error(
                    "UNDEFINED-FUNCTION",
                    &format!("Unimplemented ANSI Common Lisp operator: {name}"),
                    Value::from_symbol_raw(sym.0),
                ))
            }
            NativeClosure::ModifyMacro { .. } | NativeClosure::CompilerMacro { .. } => {
                let mut env = LexicalEnv::new();
                self.apply_native_closure(idx, args, &mut env)
            }
        }
    }

    fn apply_native_closure(
        &mut self,
        idx: u32,
        args: &[Value],
        caller_env: &mut LexicalEnv,
    ) -> Result<Value, ControlSignal> {
        match &self.native_closures[idx as usize] {
            NativeClosure::ModifyMacro { fn_sym, params } => {
                let fn_sym = *fn_sym;
                let params = Rc::clone(params);
                let form = args.first().copied().unwrap_or(Value::NIL);
                let arg_datum = self.heap.cdr(form).unwrap_or(Value::NIL);
                self.expand_modify_macro(fn_sym, &params, arg_datum, form, caller_env)
            }
            NativeClosure::CompilerMacro { inner } => {
                let inner = *inner;
                let cm_form = args.first().copied().unwrap_or(Value::NIL);
                let Some(cid) = cm_form.as_cons() else {
                    return Ok(cm_form);
                };
                let head = self.heap.conses.car(cid);
                let mut arg_datum = self.heap.conses.cdr(cid);
                if let Some(h_raw) = head.as_symbol_raw()
                    && self.heap.symbols.name(SymbolId(h_raw)) == "FUNCALL"
                    && let Some(c1) = arg_datum.as_cons()
                {
                    arg_datum = self.heap.conses.cdr(c1);
                }
                self.invoke_macro_expander(inner, cm_form, arg_datum, caller_env)
            }
            _ => self.apply_native_closure_fast(idx, args),
        }
    }

    /// Apply a `Function` value (either a compiled/interpreted `Closure` or a Rust `BuiltinFn`).
    pub fn apply_function(
        &mut self,
        func: Value,
        args: &[Value],
        caller_env: &mut LexicalEnv,
    ) -> Result<Value, ControlSignal> {
        self.multiple_values.clear();
        let resolved_func = self.resolve_callable(func)?;

        let Some((kind, idx)) = resolved_func.as_function() else {
            return Err(self.make_error(
                "TYPE-ERROR",
                &format!("{} is not a FUNCTION", self.heap.prin1(func)),
                func,
            ));
        };

        let fn_sym_opt = func.as_symbol_raw().map(SymbolId);
        if (self.debug_flags & DEBUG_FLAG_RECORD) != 0 {
            self.check_record_pause()?;
        }

        match kind {
            0 => {
                // Automatic Hot-Function Tier Promotion (Tier-0 AST -> Tier-1 Bytecode on 1st call)
                let c_idx = idx as usize;
                let step_active = (self.debug_flags & DEBUG_FLAG_STEP) != 0;
                if !step_active && let Some(bc_idx) = self.closures[c_idx].compiled_bc {
                    if self.debug_flags
                        & (DEBUG_FLAG_TRACE
                            | DEBUG_FLAG_BREAKPOINTS
                            | DEBUG_FLAG_RECORD
                            | DEBUG_FLAG_PROFILE)
                        != 0
                    {
                        let sym = fn_sym_opt.or(self.closures[c_idx].name);
                        let tent = self.debug_call_enter(sym, args)?;
                        let rec_ent = self.record_call_enter(sym, "#<CLOSURE>", args)?;
                        let prof_ent = self.profile_call_enter(sym);
                        let res = self.exec_bytecode_closure_idx(idx, bc_idx, args);
                        self.profile_call_exit(prof_ent);
                        self.debug_call_exit(sym, tent, &res);
                        self.record_call_exit(rec_ent, sym, "#<CLOSURE>", &res)?;
                        return res;
                    }
                    return self.exec_bytecode_closure_idx(idx, bc_idx, args);
                }
                if !step_active && self.evaluator_mode() != EvaluatorMode::Interpret {
                    self.closures[c_idx].call_count += 1;
                    if self.closures[c_idx].call_count == 1
                        && let Ok(Some(bc_idx)) = self.compile_closure_idx(c_idx)
                    {
                        if self.debug_flags
                            & (DEBUG_FLAG_TRACE
                                | DEBUG_FLAG_BREAKPOINTS
                                | DEBUG_FLAG_RECORD
                                | DEBUG_FLAG_PROFILE)
                            != 0
                        {
                            let sym = fn_sym_opt.or(self.closures[c_idx].name);
                            let tent = self.debug_call_enter(sym, args)?;
                            let rec_ent = self.record_call_enter(sym, "#<CLOSURE>", args)?;
                            let prof_ent = self.profile_call_enter(sym);
                            let res = self.exec_bytecode_closure_idx(idx, bc_idx, args);
                            self.profile_call_exit(prof_ent);
                            self.debug_call_exit(sym, tent, &res);
                            self.record_call_exit(rec_ent, sym, "#<CLOSURE>", &res)?;
                            return res;
                        }
                        return self.exec_bytecode_closure_idx(idx, bc_idx, args);
                    }
                }

                // Lexical Closure (Tier-0 AST Interpreter)
                let closure_name = self.closures[c_idx].name;
                let closure_body = Rc::clone(&self.closures[c_idx].body);
                let nullary = self.closures[c_idx].params.is_empty();
                let closure_specials = self.collect_declared_specials(&closure_body);

                if self.debug_flags == 0 {
                    let mut call_env = self.closures[c_idx].env.clone();
                    let mut dynamic_restores = Vec::new();
                    let saved_specials_len = call_env.local_specials.len();
                    for sym in &closure_specials {
                        call_env.push_local_special(*sym, usize::MAX);
                    }
                    if nullary {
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
                    } else {
                        let params = Rc::clone(&self.closures[c_idx].params);
                        if let Err(e) = self.bind_lambda_list(
                            &params,
                            args,
                            &mut call_env,
                            &mut dynamic_restores,
                            func,
                        ) {
                            self.restore_dynamic_vars(dynamic_restores);
                            return Err(e);
                        }
                    }
                    call_env.finalize_binding_specials(saved_specials_len, call_env.vars.len());
                    return self.exec_closure_body(
                        closure_name,
                        &closure_body,
                        &mut call_env,
                        dynamic_restores,
                    );
                }

                // Debug-instrumented Tier-0 closure frame with live locals, breakpoints, trace, return & retry
                let mut cur_args = args.to_vec();
                loop {
                    let mut call_env = self.closures[c_idx].env.clone();
                    let mut dynamic_restores = Vec::new();
                    let saved_specials_len = call_env.local_specials.len();
                    for sym in &closure_specials {
                        call_env.push_local_special(*sym, usize::MAX);
                    }
                    if nullary {
                        if !cur_args.is_empty() {
                            return Err(self.make_error(
                                "PROGRAM-ERROR",
                                &format!(
                                    "Too many arguments ({}) supplied to 0-arg function",
                                    cur_args.len()
                                ),
                                func,
                            ));
                        }
                    } else {
                        let params = Rc::clone(&self.closures[c_idx].params);
                        if let Err(e) = self.bind_lambda_list(
                            &params,
                            &cur_args,
                            &mut call_env,
                            &mut dynamic_restores,
                            func,
                        ) {
                            self.restore_dynamic_vars(dynamic_restores);
                            return Err(e);
                        }
                    }
                    call_env.finalize_binding_specials(saved_specials_len, call_env.vars.len());

                    let frame_id = self.next_frame_id();
                    let sym_opt = closure_name.or(fn_sym_opt);
                    let fn_name = sym_opt.map_or_else(
                        || "#<LAMBDA>".to_string(),
                        |s| self.symbol_display_name(s),
                    );
                    let span = self.source_table.closure_spans.get(&(idx)).copied();
                    self.live_frames.push(LiveFrame::Tier0 {
                        frame_id,
                        fn_sym: sym_opt,
                        fn_name,
                        args: cur_args.clone(),
                        env_vars: call_env.var_entries().to_vec(),
                        span,
                    });

                    let mut res = match self.debug_call_enter(sym_opt, &cur_args) {
                        Ok(tent) => match self.record_call_enter(sym_opt, "#<LAMBDA>", &cur_args) {
                            Ok(rec_ent) => {
                                let prof_ent = self.profile_call_enter(sym_opt);
                                let r = self.exec_closure_body(
                                    closure_name,
                                    &closure_body,
                                    &mut call_env,
                                    dynamic_restores,
                                );
                                self.profile_call_exit(prof_ent);
                                self.debug_call_exit(sym_opt, tent, &r);
                                if let Err(pause_sig) =
                                    self.record_call_exit(rec_ent, sym_opt, "#<LAMBDA>", &r)
                                {
                                    Err(pause_sig)
                                } else {
                                    r
                                }
                            }
                            Err(sig) => {
                                self.restore_dynamic_vars(dynamic_restores);
                                Err(sig)
                            }
                        },
                        Err(sig) => {
                            self.restore_dynamic_vars(dynamic_restores);
                            Err(sig)
                        }
                    };

                    if !self.debug_unwinding && matches!(res, Err(ControlSignal::Condition(_))) {
                        if let Err(ControlSignal::Condition(rep)) = res {
                            res = self.maybe_debug_condition(rep);
                        }
                    }

                    self.live_frames.pop();

                    match res {
                        Err(ControlSignal::DebugReturn {
                            frame_id: target_fid,
                            value,
                            multiple_values,
                        }) if target_fid == frame_id => {
                            self.multiple_values = multiple_values;
                            return Ok(value);
                        }
                        Err(ControlSignal::DebugRestart {
                            frame_id: target_fid,
                            new_args,
                        }) if target_fid == frame_id => {
                            if let Some(na) = new_args {
                                cur_args = na;
                            }
                            if let Some(sym) = sym_opt {
                                let cur_global = self.heap.symbols.get(sym).function;
                                if cur_global != Value::UNBOUND && cur_global != resolved_func {
                                    return self.apply_function(cur_global, &cur_args, caller_env);
                                }
                            }
                        }
                        other => return other,
                    }
                }
            }
            1 => {
                // Builtin Rust Primitive
                let (_, f) = self.builtins[idx as usize];
                let tent = if self.debug_flags & (DEBUG_FLAG_TRACE | DEBUG_FLAG_BREAKPOINTS) != 0 {
                    self.debug_call_enter(fn_sym_opt, args)?
                } else {
                    (None, None)
                };
                let res = if idx == self.gc_builtin_idx {
                    let saved_t0 = self.tier0_root_cells.len();
                    for (_, rc) in caller_env.var_entries() {
                        self.tier0_root_cells.push(Rc::clone(rc));
                    }
                    let res = f(self, args);
                    self.tier0_root_cells.truncate(saved_t0);
                    res
                } else {
                    let _ = caller_env;
                    f(self, args)
                };
                if tent.0.is_some() {
                    self.debug_call_exit(fn_sym_opt, tent, &res);
                }
                if res.is_ok() && (self.debug_flags & DEBUG_FLAG_RECORD) != 0 {
                    self.check_record_pause()?;
                }
                res
            }
            2 => {
                // Compiled Tier-1 Bytecode Function!
                if self.debug_flags
                    & (DEBUG_FLAG_TRACE
                        | DEBUG_FLAG_BREAKPOINTS
                        | DEBUG_FLAG_RECORD
                        | DEBUG_FLAG_PROFILE)
                    != 0
                {
                    let sym = fn_sym_opt.or(self.bytecode_chunks[idx as usize].name);
                    let tent = self.debug_call_enter(sym, args)?;
                    let rec_ent = self.record_call_enter(sym, "#<BYTECODE-FN>", args)?;
                    let prof_ent = self.profile_call_enter(sym);
                    let res = self.exec_bytecode_idx(idx, args);
                    self.profile_call_exit(prof_ent);
                    self.debug_call_exit(sym, tent, &res);
                    self.record_call_exit(rec_ent, sym, "#<BYTECODE-FN>", &res)?;
                    res
                } else {
                    self.exec_bytecode_idx(idx, args)
                }
            }
            3 => {
                // Full CLOS Generic Function Dispatch with inline ClassId cache!
                let plan = self.resolve_gf_dispatch(idx, args, func)?;
                self.exec_gf_dispatch(plan, args, caller_env, func)
            }
            4 => self.apply_native_closure(idx, args, caller_env),
            _ => Err(self.make_error("PROGRAM-ERROR", "Unknown function kind", func)),
        }
    }

    pub(crate) fn closure_uses_cnm(&mut self, fn_val: Value) -> bool {
        match fn_val.as_function() {
            Some((2, bc_idx)) => self.bytecode_chunks[bc_idx as usize].uses_cnm,
            Some((0, c_idx)) => {
                let bc = if let Some(bc_idx) = self.closures[c_idx as usize].compiled_bc {
                    Some(bc_idx)
                } else if self.evaluator_mode() != EvaluatorMode::Interpret {
                    self.compile_closure_idx(c_idx as usize).ok().flatten()
                } else {
                    None
                };
                if let Some(bc_idx) = bc {
                    self.bytecode_chunks[bc_idx as usize].uses_cnm
                } else {
                    true
                }
            }
            _ => true,
        }
    }

    #[inline]
    fn arg_cid_code(&self, v: Value) -> u32 {
        self.instance_class_and_idx(v)
            .map(|(cid, _)| cid)
            .or_else(|| self.builtin_class_id(v))
            .map_or(u32::MAX, |c| c.0)
    }

    pub(crate) fn resolve_gf_dispatch(
        &mut self,
        gf_idx: u32,
        args: &[Value],
        func: Value,
    ) -> Result<CachedDispatch, ControlSignal> {
        let (max_spec, has_eql, method_comb) = {
            let gf = &self.generics[gf_idx as usize];
            (gf.max_spec_len, gf.has_eql_specializers, gf.method_combination)
        };
        let cacheable = !has_eql && max_spec <= 4;
        let mut cache_key = [u32::MAX; 4];
        let mut key_len = 0u8;
        if cacheable {
            let k = args.len().min(max_spec as usize);
            key_len = k as u8;
            for (slot, &arg) in cache_key[..k].iter_mut().zip(args[..k].iter()) {
                *slot = self.arg_cid_code(arg);
            }
            let cache = &self.generics[gf_idx as usize].dispatch_cache;
            for entry in cache {
                if entry.key_len == key_len && entry.key[..k] == cache_key[..k] {
                    return Ok(entry.plan.clone());
                }
            }
        }

        let gf_name = self.generics[gf_idx as usize].name;
        let methods = self.generics[gf_idx as usize].methods.clone();
        let arg_cids: Vec<Option<rucl_core::ClassId>> = args
            .iter()
            .map(|&v| {
                self.instance_class_and_idx(v)
                    .map(|(cid, _)| cid)
                    .or_else(|| self.builtin_class_id(v))
            })
            .collect();

        let mut applicable: Vec<(Vec<usize>, &MethodEntry)> = Vec::new();
        for m in &methods {
            let req_len = m.specializers.len();
            if args.len() < req_len {
                continue;
            }
            let mut ranks = Vec::with_capacity(req_len);
            let mut matches_all = true;
            for i in 0..req_len {
                if let Some(eql_val) = m.eql_specializers[i] {
                    if self.values_eql(args[i], eql_val) {
                        ranks.push(0);
                    } else {
                        matches_all = false;
                        break;
                    }
                } else if let Some(req_cid) = m.specializers[i] {
                    let Some(arg_cid) = arg_cids[i] else {
                        matches_all = false;
                        break;
                    };
                    if let Some(pos) = self.classes[arg_cid.0 as usize]
                        .cpl
                        .iter()
                        .position(|&c| c == req_cid)
                    {
                        ranks.push(pos + 1);
                    } else {
                        matches_all = false;
                        break;
                    }
                } else {
                    ranks.push(usize::MAX);
                }
            }
            if matches_all {
                applicable.push((ranks, m));
            }
        }
        applicable.sort_by(|(a, _), (b, _)| a.cmp(b));
        if applicable.is_empty()
            && !methods.is_empty()
            && methods.iter().all(|m| args.len() < m.specializers.len())
        {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                &format!(
                    "Invalid number of arguments for generic function {}",
                    self.heap.symbols.name(gf_name)
                ),
                func,
            ));
        }

        let custom_comb = method_comb
            .filter(|(op_sym, _)| self.heap.symbols.name(*op_sym) != "STANDARD");
        let plan = if let Some((op_sym, most_specific_last)) = custom_comb {
            let mut around = Vec::new();
            let mut op_primaries = Vec::new();
            for (_, m) in applicable {
                match m.qualifier {
                    MethodQualifier::Around => around.push(m.closure),
                    MethodQualifier::Primary
                        if m.custom_qualifier == Some(op_sym)
                            || m.custom_qualifier.is_some_and(|cq| {
                                self.heap.symbols.name(cq) == self.heap.symbols.name(op_sym)
                            }) =>
                    {
                        op_primaries.push(m.closure);
                    }
                    _ => {}
                }
            }
            if most_specific_last {
                op_primaries.reverse();
            }
            if op_primaries.is_empty() && around.is_empty() {
                return Err(self.make_error(
                    "ERROR",
                    &format!(
                        "No applicable method for generic function {}",
                        self.heap.symbols.name(gf_name)
                    ),
                    func,
                ));
            }
            let mut steps: Vec<NextMethodStep> =
                around.into_iter().map(NextMethodStep::Closure).collect();
            steps.push(NextMethodStep::OperatorCombination {
                operator: op_sym,
                methods: op_primaries,
            });
            CachedDispatch::Steps(Rc::from(steps))
        } else {
            let mut around = Vec::new();
            let mut before = Vec::new();
            let mut primary = Vec::new();
            let mut after = Vec::new();
            for (_, m) in applicable {
                match m.qualifier {
                    MethodQualifier::Around => around.push(m.closure),
                    MethodQualifier::Before => before.push(m.closure),
                    MethodQualifier::Primary if m.custom_qualifier.is_none() => {
                        primary.push(m.closure);
                    }
                    MethodQualifier::Primary => {}
                    MethodQualifier::After => after.push(m.closure),
                }
            }
            after.reverse();

            if primary.is_empty() && around.is_empty() {
                return Err(self.make_error(
                    "ERROR",
                    &format!(
                        "No applicable method for generic function {}",
                        self.heap.symbols.name(gf_name)
                    ),
                    func,
                ));
            }

            if around.is_empty()
                && before.is_empty()
                && after.is_empty()
                && primary.len() == 1
                && !self.closure_uses_cnm(primary[0])
            {
                CachedDispatch::SinglePrimary(primary[0])
            } else {
                let mut steps: Vec<NextMethodStep> =
                    around.into_iter().map(NextMethodStep::Closure).collect();
                steps.push(NextMethodStep::CoreCombination {
                    before,
                    primary,
                    after,
                });
                CachedDispatch::Steps(Rc::from(steps))
            }
        };

        if cacheable {
            let cache = &mut self.generics[gf_idx as usize].dispatch_cache;
            if cache.len() >= 16 {
                cache.remove(0);
            }
            cache.push(EffectiveMethodCacheEntry {
                key: cache_key,
                key_len,
                plan: plan.clone(),
            });
        }
        Ok(plan)
    }

    pub(crate) fn exec_gf_dispatch(
        &mut self,
        plan: CachedDispatch,
        args: &[Value],
        caller_env: &mut LexicalEnv,
        func: Value,
    ) -> Result<Value, ControlSignal> {
        match plan {
            CachedDispatch::SinglePrimary(closure_val) => {
                self.apply_function(closure_val, args, caller_env)
            }
            CachedDispatch::Steps(steps) => {
                self.exec_next_method_chain(args, &steps, caller_env, func)
            }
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
                "ERROR",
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
            NextMethodStep::OperatorCombination { operator, methods } => {
                if methods.is_empty() {
                    return Err(self.make_error(
                        "ERROR",
                        "No applicable method for generic function",
                        func,
                    ));
                }
                let op_name = self.heap.symbols.name(*operator).to_string();
                match op_name.as_str() {
                    "PROGN" => {
                        let mut res = Value::NIL;
                        for &m_fn in methods {
                            res = self.apply_function(m_fn, args, caller_env)?;
                        }
                        Ok(res)
                    }
                    "AND" => {
                        let mut res = Value::NIL;
                        for &m_fn in methods {
                            res = self.apply_function(m_fn, args, caller_env)?;
                            if res.is_nil() {
                                return Ok(Value::NIL);
                            }
                        }
                        Ok(res)
                    }
                    "OR" => {
                        for &m_fn in methods {
                            let res = self.apply_function(m_fn, args, caller_env)?;
                            if !res.is_nil() {
                                return Ok(res);
                            }
                        }
                        Ok(Value::NIL)
                    }
                    _ => {
                        let mut vals = Vec::with_capacity(methods.len());
                        for &m_fn in methods {
                            vals.push(self.apply_function(m_fn, args, caller_env)?);
                        }
                        let op_fn = self.heap.symbols.get(*operator).function;
                        if op_fn != Value::UNBOUND {
                            return self.apply_function(op_fn, &vals, caller_env);
                        }
                        Err(self.make_error(
                            "UNDEFINED-FUNCTION",
                            &format!("Undefined method-combination operator {op_name}"),
                            Value::from_symbol_raw(operator.0),
                        ))
                    }
                }
            }
        }
    }

    fn bind_pattern(
        &mut self,
        pat: &ParamPattern,
        val: Value,
        call_env: &mut LexicalEnv,
        dynamic_restores: &mut Vec<(SymbolId, Value)>,
        site: Value,
    ) -> Result<(), ControlSignal> {
        match pat {
            ParamPattern::Symbol(sym) => {
                self.bind_param(*sym, val, call_env, dynamic_restores);
                Ok(())
            }
            ParamPattern::Destructure(sub_ll) => {
                self.bind_destructuring_value(sub_ll, val, None, call_env, dynamic_restores, site)
            }
        }
    }

    #[inline]
    pub(crate) fn lookup_keyword_pair(key_slice: &[Value], kw_val: Value) -> Option<Value> {
        key_slice
            .as_chunks::<2>()
            .0
            .iter()
            .find(|pair| pair[0] == kw_val)
            .map(|pair| pair[1])
    }

    pub(crate) fn check_keyword_pairs(
        heap: &Heap,
        aok_val: Value,
        key_slice: &[Value],
        keys: &[SymbolId],
        allow_other_keys: bool,
        site: Value,
    ) -> Result<(), ControlSignal> {
        let make_err = |msg: String| {
            ControlSignal::Condition(ConditionReport {
                condition_type: "PROGRAM-ERROR".to_string(),
                message: msg,
                form: heap.prin1(site),
                restarts: Vec::new(),
                instance: Value::UNBOUND,
                handlers_invoked: false,
                datum_raw: site.0,
            })
        };
        if !key_slice.len().is_multiple_of(2) {
            return Err(make_err("Odd number of keyword arguments".to_string()));
        }
        let first_aok = Self::lookup_keyword_pair(key_slice, aok_val);
        if allow_other_keys || first_aok.is_some_and(Value::is_truthy) {
            return Ok(());
        }
        for pair in key_slice.as_chunks::<2>().0 {
            let k = pair[0];
            if k == aok_val {
                continue;
            }
            let known = keys
                .iter()
                .any(|&kw_sym| Value::from_symbol_raw(kw_sym.0) == k);
            if !known {
                return Err(make_err(format!(
                    "Unknown keyword argument {}",
                    heap.prin1(k)
                )));
            }
        }
        Ok(())
    }

    fn bind_keys_and_aux(
        &mut self,
        params: &LambdaList,
        key_slice: &[Value],
        call_env: &mut LexicalEnv,
        dynamic_restores: &mut Vec<(SymbolId, Value)>,
        site: Value,
    ) -> Result<(), ControlSignal> {
        if params.has_keys || !params.keys.is_empty() || params.allow_other_keys {
            let kw_syms: Vec<SymbolId> = params.keys.iter().map(|kp| kp.keyword).collect();
            Self::check_keyword_pairs(
                &self.heap,
                self.kw_allow_other_keys,
                key_slice,
                &kw_syms,
                params.allow_other_keys,
                site,
            )?;
            for kp in &params.keys {
                let kw_val = Value::from_symbol_raw(kp.keyword.0);
                let found = Self::lookup_keyword_pair(key_slice, kw_val);
                let (val, supplied) = if let Some(v) = found {
                    (v, Value::T)
                } else {
                    let v = self.eval(kp.default, call_env)?;
                    (v, Value::NIL)
                };
                self.bind_pattern(&kp.pattern, val, call_env, dynamic_restores, site)?;
                if let Some(sp_sym) = kp.supplied_p {
                    self.bind_param(sp_sym, supplied, call_env, dynamic_restores);
                }
            }
        }
        for &(aux_sym, aux_init) in &params.aux {
            let val = if aux_init.is_nil() {
                Value::NIL
            } else {
                self.eval(aux_init, call_env)?
            };
            self.bind_param(aux_sym, val, call_env, dynamic_restores);
        }
        Ok(())
    }

    fn bind_destructuring_value(
        &mut self,
        params: &LambdaList,
        datum: Value,
        whole_override: Option<Value>,
        call_env: &mut LexicalEnv,
        dynamic_restores: &mut Vec<(SymbolId, Value)>,
        site: Value,
    ) -> Result<(), ControlSignal> {
        if let Some(w_sym) = params.whole {
            self.bind_param(
                w_sym,
                whole_override.unwrap_or(datum),
                call_env,
                dynamic_restores,
            );
        }
        if let Some(e_sym) = params.environment {
            self.bind_param(e_sym, Value::NIL, call_env, dynamic_restores);
        }

        let mut cur = datum;
        for req_pat in &params.required {
            let Some(cid) = cur.as_cons() else {
                return Err(self.make_error(
                    "PROGRAM-ERROR",
                    "Too few elements while destructuring lambda list",
                    datum,
                ));
            };
            let val = self.heap.conses.car(cid);
            cur = self.heap.conses.cdr(cid);
            self.bind_pattern(req_pat, val, call_env, dynamic_restores, site)?;
        }

        for opt in &params.optional {
            let (val, was_supplied) = if let Some(cid) = cur.as_cons() {
                let v = self.heap.conses.car(cid);
                cur = self.heap.conses.cdr(cid);
                (v, Value::T)
            } else if cur.is_nil() {
                let v = self.eval(opt.default, call_env)?;
                (v, Value::NIL)
            } else {
                return Err(self.make_error(
                    "PROGRAM-ERROR",
                    "Improper dotted tail while destructuring optional parameter",
                    datum,
                ));
            };
            self.bind_pattern(&opt.pattern, val, call_env, dynamic_restores, site)?;
            if let Some(sp_sym) = opt.supplied_p {
                self.bind_param(sp_sym, was_supplied, call_env, dynamic_restores);
            }
        }

        if let Some(rest_pat) = &params.rest {
            self.bind_pattern(rest_pat, cur, call_env, dynamic_restores, site)?;
        }

        if params.has_keys || !params.keys.is_empty() || params.allow_other_keys {
            let key_items = self
                .heap
                .list_to_vec(cur)
                .map_err(|m| self.make_error("PROGRAM-ERROR", &m, datum))?;
            self.bind_keys_and_aux(params, &key_items, call_env, dynamic_restores, site)?;
        } else {
            if params.rest.is_none() && !cur.is_nil() {
                return Err(self.make_error(
                    "PROGRAM-ERROR",
                    "Excess elements while destructuring lambda list",
                    datum,
                ));
            }
            self.bind_keys_and_aux(params, &[], call_env, dynamic_restores, site)?;
        }
        Ok(())
    }

    fn bind_lambda_list(
        &mut self,
        params: &LambdaList,
        args: &[Value],
        call_env: &mut LexicalEnv,
        dynamic_restores: &mut Vec<(SymbolId, Value)>,
        func: Value,
    ) -> Result<(), ControlSignal> {
        if let Some(w_sym) = params.whole {
            let whole_list = self.heap.list(args);
            self.bind_param(w_sym, whole_list, call_env, dynamic_restores);
        }
        if let Some(e_sym) = params.environment {
            self.bind_param(e_sym, Value::NIL, call_env, dynamic_restores);
        }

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
            self.bind_pattern(req_pat, val, call_env, dynamic_restores, func)?;
        }

        // 2. Bind `&optional` parameters
        for opt in &params.optional {
            let (val, was_supplied) = if arg_idx < args.len() {
                let v = args[arg_idx];
                arg_idx += 1;
                (v, Value::T)
            } else {
                let v = self.eval(opt.default, call_env)?;
                (v, Value::NIL)
            };
            self.bind_pattern(&opt.pattern, val, call_env, dynamic_restores, func)?;
            if let Some(sp_sym) = opt.supplied_p {
                self.bind_param(sp_sym, was_supplied, call_env, dynamic_restores);
            }
        }

        // 3. Bind `&rest`/`&body` parameter
        if let Some(rest_pat) = &params.rest {
            let rest_list = self.heap.list(&args[arg_idx..]);
            self.bind_pattern(rest_pat, rest_list, call_env, dynamic_restores, func)?;
        }

        // 4. Bind `&key` and `&aux` parameters
        let tail_slice = &args[arg_idx..];
        if !params.has_keys && params.keys.is_empty() && !params.allow_other_keys {
            if params.rest.is_none() && arg_idx < args.len() {
                return Err(self.make_error(
                    "PROGRAM-ERROR",
                    &format!("Too many arguments: got {}", args.len()),
                    func,
                ));
            }
            self.bind_keys_and_aux(params, &[], call_env, dynamic_restores, func)?;
        } else {
            self.bind_keys_and_aux(params, tail_slice, call_env, dynamic_restores, func)?;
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
        if self.heap.symbols.get(sym).is_special || env.is_binding_special(sym) {
            let old = self.heap.symbols.get(sym).value;
            dynamic_restores.push((sym, old));
            self.heap.symbols.get_mut(sym).value = val;
        } else {
            env.bind_var(sym, val);
        }
    }

    pub fn num_to_f64(&self, val: Value) -> Result<f64, ControlSignal> {
        if let Some(f) = self.heap.get_real_f64(val) {
            return Ok(f);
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
            (self.heap.get_rational_big(a), self.heap.get_rational_big(b))
        {
            if d1.is_one() && d2.is_one() {
                return Ok(self.heap.alloc_bigint(n1.add(&n2)));
            }
            return self
                .heap
                .alloc_ratio_big(n1.mul(&d2).add(&n2.mul(&d1)), d1.mul(&d2))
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
            (self.heap.get_rational_big(a), self.heap.get_rational_big(b))
        {
            if d1.is_one() && d2.is_one() {
                return Ok(self.heap.alloc_bigint(n1.sub(&n2)));
            }
            return self
                .heap
                .alloc_ratio_big(n1.mul(&d2).sub(&n2.mul(&d1)), d1.mul(&d2))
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
            (self.heap.get_rational_big(a), self.heap.get_rational_big(b))
        {
            if d1.is_one() && d2.is_one() {
                return Ok(self.heap.alloc_bigint(n1.mul(&n2)));
            }
            return self
                .heap
                .alloc_ratio_big(n1.mul(&n2), d1.mul(&d2))
                .map_err(|m| self.make_error("ARITHMETIC-ERROR", &m, a));
        }
        self.float_bin_op(a, b, |x, y| x * y, |x, y| x * y)
    }

    pub fn num_div(&mut self, a: Value, b: Value) -> Result<Value, ControlSignal> {
        // Exact rational division produces exact Ratios (or demotes to Integer when divisible)!
        if let (Some((n1, d1)), Some((n2, d2))) =
            (self.heap.get_rational_big(a), self.heap.get_rational_big(b))
        {
            if n2.is_zero() {
                return Err(self.make_error(
                    "DIVISION-BY-ZERO",
                    "Arithmetic error DIVISION-BY-ZERO",
                    b,
                ));
            }
            return self
                .heap
                .alloc_ratio_big(n1.mul(&d2), d1.mul(&n2))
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

    /// Convert any finite IEEE-754 `f64` to its exact rational `(num, den)` (`den` a power of 2).
    fn f64_to_exact_rational(f: f64) -> Option<(BigInt, BigInt)> {
        if !f.is_finite() {
            return None;
        }
        if f == 0.0 {
            return Some((BigInt::from_i64(0), BigInt::from_i64(1)));
        }
        let bits = f.to_bits();
        let neg = (bits >> 63) != 0;
        let raw_exp = ((bits >> 52) & 0x7FF) as i32;
        let frac = bits & ((1u64 << 52) - 1);
        let (mant, exp) = if raw_exp == 0 {
            (frac, -1074)
        } else {
            (frac | (1u64 << 52), raw_exp - 1075)
        };
        let tz = mant.trailing_zeros();
        let m = mant >> tz;
        let e = exp + tz as i32;
        let mut num = BigInt::from_u64(m);
        if neg {
            num = num.neg();
        }
        if e >= 0 {
            Some((num.shl_bits(e as u32), BigInt::from_i64(1)))
        } else {
            Some((num, BigInt::from_i64(1).shl_bits((-e) as u32)))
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
        let ra = self.heap.get_rational_big(a);
        let rb = self.heap.get_rational_big(b);
        if let (Some((n1, d1)), Some((n2, d2))) = (ra.as_ref(), rb.as_ref()) {
            return Ok(Some(n1.mul(d2).cmp(&n2.mul(d1))));
        }
        if let Some((n1, d1)) = ra {
            let fb = self.num_to_f64(b)?;
            if let Some((n2, d2)) = Self::f64_to_exact_rational(fb) {
                return Ok(Some(n1.mul(&d2).cmp(&n2.mul(&d1))));
            }
            if fb.is_nan() {
                return Ok(None);
            }
            return Ok(Some(if fb.is_sign_positive() {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Greater
            }));
        }
        if let Some((n2, d2)) = rb {
            let fa = self.num_to_f64(a)?;
            if let Some((n1, d1)) = Self::f64_to_exact_rational(fa) {
                return Ok(Some(n1.mul(&d2).cmp(&n2.mul(&d1))));
            }
            if fa.is_nan() {
                return Ok(None);
            }
            return Ok(Some(if fa.is_sign_positive() {
                std::cmp::Ordering::Greater
            } else {
                std::cmp::Ordering::Less
            }));
        }
        let fa = self.num_to_f64(a)?;
        let fb = self.num_to_f64(b)?;
        Ok(fa.partial_cmp(&fb))
    }

    pub(crate) fn complex_parts_f64(
        &self,
        val: Value,
    ) -> Result<(f64, f64, bool, bool), ControlSignal> {
        if let Some((re, im)) = self.heap.get_complex(val) {
            let is_double =
                self.heap.get_double_f64(re).is_some() || self.heap.get_double_f64(im).is_some();
            return Ok((self.num_to_f64(re)?, self.num_to_f64(im)?, true, is_double));
        }
        let is_double = self.heap.get_double_f64(val).is_some();
        Ok((self.num_to_f64(val)?, 0.0, false, is_double))
    }

    pub(crate) fn alloc_float_prec(&mut self, f: f64, is_double: bool) -> Value {
        if is_double {
            self.heap.alloc_f64(f)
        } else {
            Value::from_f32(f as f32)
        }
    }

    pub(crate) fn alloc_complex_prec(&mut self, re: f64, im: f64, is_double: bool) -> Value {
        let rv = self.alloc_float_prec(re, is_double);
        let iv = self.alloc_float_prec(im, is_double);
        self.heap.alloc_complex(rv, iv)
    }

    pub fn num_cmp(&self, a: Value, b: Value) -> Result<std::cmp::Ordering, ControlSignal> {
        Ok(self
            .num_partial_cmp(a, b)?
            .unwrap_or(std::cmp::Ordering::Equal))
    }

    /// Recursive ANSI Common Lisp `FORMAT` engine supporting `~A`, `~S`, `~D`, `~X`, `~B`, `~O`,
    /// `~{...~^...~}` iteration, `~:[false~;true~]` / `~[...~]` conditionals, `~%`, `~&`, and `~~`.
    fn parse_format_prefix(
        &self,
        fmt_str: &str,
        pos: &mut usize,
        args: &[Value],
        arg_idx: &mut usize,
    ) -> (Vec<Option<i64>>, Vec<Option<char>>, bool, bool) {
        let mut ints: Vec<Option<i64>> = Vec::new();
        let mut chars: Vec<Option<char>> = Vec::new();
        loop {
            let rem = &fmt_str[*pos..];
            let Some(c) = rem.chars().next() else {
                break;
            };
            if c == ',' {
                ints.push(None);
                chars.push(None);
                *pos += 1;
                continue;
            }
            let parsed: Option<(Option<i64>, Option<char>)> = if c == '\'' {
                let mut it = rem.chars();
                it.next();
                it.next().map(|ch| {
                    *pos += 1 + ch.len_utf8();
                    (None, Some(ch))
                })
            } else if c == 'v' || c == 'V' {
                *pos += 1;
                let v = args.get(*arg_idx).copied();
                if v.is_some() {
                    *arg_idx += 1;
                }
                Some(match v {
                    Some(val) if val.as_char().is_some() => (None, val.as_char()),
                    Some(val) => (self.heap.get_int(val).map(|n| n as i64), None),
                    None => (None, None),
                })
            } else if c == '#' {
                *pos += 1;
                Some((Some((args.len().saturating_sub(*arg_idx)) as i64), None))
            } else if c.is_ascii_digit()
                || ((c == '-' || c == '+') && rem.as_bytes().get(1).is_some_and(u8::is_ascii_digit))
            {
                let mut end = 1;
                let bytes = rem.as_bytes();
                while end < bytes.len() && bytes[end].is_ascii_digit() {
                    end += 1;
                }
                let n = rem[..end].parse::<i64>().unwrap_or(0);
                *pos += end;
                Some((Some(n), None))
            } else {
                None
            };
            match parsed {
                Some((iv, cv)) => {
                    ints.push(iv);
                    chars.push(cv);
                    if fmt_str.as_bytes().get(*pos) == Some(&b',') {
                        *pos += 1;
                    } else {
                        break;
                    }
                }
                None => break,
            }
        }
        let mut colon_mod = false;
        let mut at_mod = false;
        while *pos < fmt_str.len() {
            match fmt_str.as_bytes()[*pos] {
                b':' => colon_mod = true,
                b'@' => at_mod = true,
                _ => break,
            }
            *pos += 1;
        }
        (ints, chars, colon_mod, at_mod)
    }

    fn find_matching_format_close_mods(
        s: &str,
        open: char,
        close: char,
    ) -> Option<(usize, usize, bool, bool)> {
        let mut depth = 0usize;
        let mut i = 0usize;
        while i < s.len() {
            let ch = s[i..].chars().next()?;
            let tilde_idx = i;
            i += ch.len_utf8();
            if ch != '~' {
                continue;
            }
            loop {
                let rem = &s[i..];
                let pc = rem.chars().next()?;
                if pc == '\'' {
                    let mut it = rem.chars();
                    it.next();
                    let lit = it.next()?;
                    i += 1 + lit.len_utf8();
                } else if pc == ','
                    || pc == '#'
                    || pc == 'v'
                    || pc == 'V'
                    || pc.is_ascii_digit()
                    || ((pc == '-' || pc == '+')
                        && rem.as_bytes().get(1).is_some_and(u8::is_ascii_digit))
                {
                    i += 1;
                } else {
                    break;
                }
            }
            let mut cmod = false;
            let mut amod = false;
            while i < s.len() {
                match s.as_bytes()[i] {
                    b':' => cmod = true,
                    b'@' => amod = true,
                    _ => break,
                }
                i += 1;
            }
            let dir = s[i..].chars().next()?;
            i += dir.len_utf8();
            if dir == open {
                depth += 1;
            } else if dir == close {
                if depth == 0 {
                    return Some((tilde_idx, i, cmod, amod));
                }
                depth -= 1;
            }
        }
        None
    }

    /// Split the interior of `~<...~>` / `~<...~:>` at top-level `~;` directives.
    /// Returns `(segments, separators)` where each separator is `(colon_mod, at_mod, raw_params)`.
    fn split_format_angle_segments(s: &str) -> (Vec<&str>, Vec<(bool, bool, &str)>) {
        let mut segs = Vec::new();
        let mut seps = Vec::new();
        let mut depth_bracket = 0usize;
        let mut depth_brace = 0usize;
        let mut depth_angle = 0usize;
        let mut start = 0usize;
        let mut i = 0usize;
        while i < s.len() {
            let Some(ch) = s[i..].chars().next() else {
                break;
            };
            let tilde_idx = i;
            i += ch.len_utf8();
            if ch != '~' {
                continue;
            }
            let param_start = i;
            loop {
                let rem = &s[i..];
                let Some(pc) = rem.chars().next() else {
                    break;
                };
                if pc == '\'' {
                    let mut it = rem.chars();
                    it.next();
                    if let Some(lit) = it.next() {
                        i += 1 + lit.len_utf8();
                    } else {
                        break;
                    }
                } else if pc == ','
                    || pc == '#'
                    || pc == 'v'
                    || pc == 'V'
                    || pc.is_ascii_digit()
                    || ((pc == '-' || pc == '+')
                        && rem.as_bytes().get(1).is_some_and(u8::is_ascii_digit))
                {
                    i += 1;
                } else {
                    break;
                }
            }
            let param_end = i;
            let mut cmod = false;
            let mut amod = false;
            while i < s.len() && matches!(s.as_bytes()[i], b':' | b'@') {
                if s.as_bytes()[i] == b':' {
                    cmod = true;
                } else {
                    amod = true;
                }
                i += 1;
            }
            let Some(dir) = s[i..].chars().next() else {
                break;
            };
            i += dir.len_utf8();
            match dir {
                '[' => depth_bracket += 1,
                ']' => depth_bracket = depth_bracket.saturating_sub(1),
                '{' => depth_brace += 1,
                '}' => depth_brace = depth_brace.saturating_sub(1),
                '<' => depth_angle += 1,
                '>' => depth_angle = depth_angle.saturating_sub(1),
                ';' if depth_bracket == 0 && depth_brace == 0 && depth_angle == 0 => {
                    segs.push(&s[start..tilde_idx]);
                    seps.push((cmod, amod, &s[param_start..param_end]));
                    start = i;
                }
                _ => {}
            }
        }
        segs.push(&s[start..]);
        (segs, seps)
    }

    fn split_format_clauses(s: &str) -> (Vec<&str>, Option<&str>) {
        let mut clauses = Vec::new();
        let mut default_clause: Option<&str> = None;
        let mut depth_bracket = 0usize;
        let mut depth_brace = 0usize;
        let mut start = 0usize;
        let mut i = 0usize;
        let mut seen_default = false;
        while i < s.len() {
            let Some(ch) = s[i..].chars().next() else {
                break;
            };
            let tilde_idx = i;
            i += ch.len_utf8();
            if ch != '~' {
                continue;
            }
            loop {
                let rem = &s[i..];
                let Some(pc) = rem.chars().next() else {
                    break;
                };
                if pc == '\'' {
                    let mut it = rem.chars();
                    it.next();
                    if let Some(lit) = it.next() {
                        i += 1 + lit.len_utf8();
                    } else {
                        break;
                    }
                } else if pc == ','
                    || pc == '#'
                    || pc == 'v'
                    || pc == 'V'
                    || pc.is_ascii_digit()
                    || ((pc == '-' || pc == '+')
                        && rem.as_bytes().get(1).is_some_and(u8::is_ascii_digit))
                {
                    i += 1;
                } else {
                    break;
                }
            }
            let mut cmod = false;
            while i < s.len() && matches!(s.as_bytes()[i], b':' | b'@') {
                if s.as_bytes()[i] == b':' {
                    cmod = true;
                }
                i += 1;
            }
            let Some(dir) = s[i..].chars().next() else {
                break;
            };
            i += dir.len_utf8();
            match dir {
                '[' => depth_bracket += 1,
                ']' => depth_bracket = depth_bracket.saturating_sub(1),
                '{' => depth_brace += 1,
                '}' => depth_brace = depth_brace.saturating_sub(1),
                ';' if depth_bracket == 0 && depth_brace == 0 => {
                    let seg = &s[start..tilde_idx];
                    if seen_default {
                        default_clause = Some(seg);
                    } else {
                        clauses.push(seg);
                    }
                    seen_default = cmod;
                    start = i;
                }
                _ => {}
            }
        }
        let tail = &s[start..];
        if seen_default {
            default_clause = Some(tail);
        } else {
            clauses.push(tail);
        }
        (clauses, default_clause)
    }

    fn format_push_padded(
        out: &mut String,
        text: &str,
        mincol: usize,
        colinc: usize,
        minpad: usize,
        padchar: char,
        pad_left: bool,
    ) {
        let len = text.chars().count();
        let mut pad = minpad;
        let step = colinc.max(1);
        while len + pad < mincol {
            pad += step;
        }
        if pad_left {
            for _ in 0..pad {
                out.push(padchar);
            }
            out.push_str(text);
        } else {
            out.push_str(text);
            for _ in 0..pad {
                out.push(padchar);
            }
        }
    }

    fn format_apply_case(s: &str, colon_mod: bool, at_mod: bool) -> String {
        match (colon_mod, at_mod) {
            (false, false) => s.to_lowercase(),
            (true, true) => s.to_uppercase(),
            (true, false) => {
                let mut res = String::with_capacity(s.len());
                let mut in_word = false;
                for ch in s.chars() {
                    if ch.is_alphanumeric() {
                        if !in_word {
                            for u in ch.to_uppercase() {
                                res.push(u);
                            }
                            in_word = true;
                        } else {
                            for l in ch.to_lowercase() {
                                res.push(l);
                            }
                        }
                    } else {
                        in_word = false;
                        res.push(ch);
                    }
                }
                res
            }
            (false, true) => {
                let mut res = String::with_capacity(s.len());
                let mut capitalized = false;
                for ch in s.chars() {
                    if !capitalized && ch.is_alphanumeric() {
                        for u in ch.to_uppercase() {
                            res.push(u);
                        }
                        capitalized = true;
                    } else {
                        for l in ch.to_lowercase() {
                            res.push(l);
                        }
                    }
                }
                res
            }
        }
    }

    fn format_integer_radix(
        n: &BigInt,
        radix: u32,
        colon_mod: bool,
        at_mod: bool,
        commachar: char,
        comma_interval: usize,
    ) -> String {
        let neg = n.is_negative();
        let raw_digits = n.abs().to_radix_string(radix.clamp(2, 36), true);
        let mut out = String::with_capacity(raw_digits.len() + 8);
        if neg {
            out.push('-');
        } else if at_mod {
            out.push('+');
        }
        if colon_mod && raw_digits.len() > comma_interval.max(1) {
            let interval = comma_interval.max(1);
            let len = raw_digits.len();
            for (i, ch) in raw_digits.chars().enumerate() {
                if i > 0 && (len - i).is_multiple_of(interval) {
                    out.push(commachar);
                }
                out.push(ch);
            }
        } else {
            out.push_str(&raw_digits);
        }
        out
    }

    fn format_roman(n: &BigInt, old: bool) -> Option<String> {
        let val = n.to_i64()?;
        let max_val = if old { 4999 } else { 3999 };
        if val <= 0 || val > max_val {
            return None;
        }
        let mut rem = val;
        let table: &[(i64, &str)] = if old {
            &[
                (1000, "M"),
                (500, "D"),
                (100, "C"),
                (50, "L"),
                (10, "X"),
                (5, "V"),
                (1, "I"),
            ]
        } else {
            &[
                (1000, "M"),
                (900, "CM"),
                (500, "D"),
                (400, "CD"),
                (100, "C"),
                (90, "XC"),
                (50, "L"),
                (40, "XL"),
                (10, "X"),
                (9, "IX"),
                (5, "V"),
                (4, "IV"),
                (1, "I"),
            ]
        };
        let mut out = String::new();
        for &(unit, sym) in table {
            while rem >= unit {
                out.push_str(sym);
                rem -= unit;
            }
        }
        Some(out)
    }

    fn english_under_1000(n: u32, ordinal: bool) -> String {
        const CARD: [&str; 20] = [
            "", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten",
            "eleven", "twelve", "thirteen", "fourteen", "fifteen", "sixteen", "seventeen",
            "eighteen", "nineteen",
        ];
        const ORD: [&str; 20] = [
            "", "first", "second", "third", "fourth", "fifth", "sixth", "seventh", "eighth",
            "ninth", "tenth", "eleventh", "twelfth", "thirteenth", "fourteenth", "fifteenth",
            "sixteenth", "seventeenth", "eighteenth", "nineteenth",
        ];
        const TENS_CARD: [&str; 10] = [
            "", "", "twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety",
        ];
        const TENS_ORD: [&str; 10] = [
            "", "", "twentieth", "thirtieth", "fortieth", "fiftieth", "sixtieth", "seventieth",
            "eightieth", "ninetieth",
        ];
        let mut parts = String::new();
        let h = (n / 100) as usize;
        let rem = (n % 100) as usize;
        if h > 0 {
            parts.push_str(CARD[h]);
            parts.push_str(" hundred");
            if rem == 0 {
                if ordinal {
                    parts.push_str("th");
                }
                return parts;
            }
            parts.push(' ');
        }
        if rem < 20 {
            parts.push_str(if ordinal { ORD[rem] } else { CARD[rem] });
        } else {
            let t = rem / 10;
            let u = rem % 10;
            if u == 0 {
                parts.push_str(if ordinal { TENS_ORD[t] } else { TENS_CARD[t] });
            } else {
                parts.push_str(TENS_CARD[t]);
                parts.push('-');
                parts.push_str(if ordinal { ORD[u] } else { CARD[u] });
            }
        }
        parts
    }

    fn format_english_int(n: &BigInt, ordinal: bool) -> String {
        const SCALES: [&str; 21] = [
            "",
            "thousand",
            "million",
            "billion",
            "trillion",
            "quadrillion",
            "quintillion",
            "sextillion",
            "septillion",
            "octillion",
            "nonillion",
            "decillion",
            "undecillion",
            "duodecillion",
            "tredecillion",
            "quattuordecillion",
            "quindecillion",
            "sexdecillion",
            "septendecillion",
            "octodecillion",
            "novemdecillion",
        ];
        if n.is_zero() {
            return if ordinal { "zeroth" } else { "zero" }.to_string();
        }
        let neg = n.is_negative();
        let digits = n.abs().to_radix_string(10, true);
        let mut chunks: Vec<(u32, usize)> = Vec::new();
        let mut end = digits.len();
        let mut scale_idx = 0usize;
        while end > 0 {
            let start = end.saturating_sub(3);
            let val: u32 = digits[start..end].parse().unwrap_or(0);
            if val > 0 {
                chunks.push((val, scale_idx));
            }
            scale_idx += 1;
            end = start;
        }
        if chunks.iter().any(|&(_, s)| s >= SCALES.len()) {
            return n.to_radix_string(10, true);
        }
        chunks.reverse();
        let last_idx = chunks.len().saturating_sub(1);
        let mut out = String::new();
        if neg {
            out.push_str("minus ");
        }
        for (i, &(val, s_idx)) in chunks.iter().enumerate() {
            if i > 0 {
                out.push(' ');
            }
            let is_last = i == last_idx;
            if s_idx == 0 {
                out.push_str(&Self::english_under_1000(val, ordinal && is_last));
            } else {
                out.push_str(&Self::english_under_1000(val, false));
                out.push(' ');
                out.push_str(SCALES[s_idx]);
                if ordinal && is_last {
                    out.push_str("th");
                }
            }
        }
        out
    }

    fn extract_sci_digits(v: Value, heap: &Heap) -> Option<(bool, Vec<u8>, i32, bool)> {
        let is_double = heap.get_double_f64(v).is_some();
        let raw = heap.get_real_f64(v)?;
        if !raw.is_finite() {
            return None;
        }
        let neg = raw.is_sign_negative() && raw != 0.0;
        let abs = raw.abs();
        if abs == 0.0 {
            return Some((neg, vec![0], 0, is_double));
        }
        let s = if is_double {
            format!("{abs:e}")
        } else {
            format!("{:e}", abs as f32)
        };
        let (mant, exp_str) = s.split_once('e')?;
        let exp: i32 = exp_str.parse().unwrap_or(0);
        let digits: Vec<u8> = mant.bytes().filter(u8::is_ascii_digit).map(|b| b - b'0').collect();
        Some((neg, digits, exp, is_double))
    }

    fn round_decimal_digits(digits: &[u8], keep: usize) -> (Vec<u8>, bool) {
        if keep == 0 {
            let bump = digits.first().copied().unwrap_or(0) >= 5;
            return (Vec::new(), bump);
        }
        let mut out: Vec<u8> = Vec::with_capacity(keep);
        for i in 0..keep {
            out.push(digits.get(i).copied().unwrap_or(0));
        }
        let next = digits.get(keep).copied().unwrap_or(0);
        let round_up = match next.cmp(&5) {
            std::cmp::Ordering::Greater => true,
            std::cmp::Ordering::Less => false,
            std::cmp::Ordering::Equal => {
                digits.get(keep + 1..).is_some_and(|s| s.iter().any(|&d| d > 0))
                    || (out.last().copied().unwrap_or(0) % 2 == 1)
            }
        };
        let mut carry = round_up;
        if carry {
            for d in out.iter_mut().rev() {
                if *d < 9 {
                    *d += 1;
                    carry = false;
                    break;
                }
                *d = 0;
            }
        }
        if carry {
            out.insert(0, 1);
            out.pop();
        }
        (out, carry)
    }

    #[allow(clippy::too_many_arguments)]
    fn format_float_e(
        &self,
        val: Value,
        width_opt: Option<usize>,
        frac_opt: Option<usize>,
        exp_opt: Option<usize>,
        scale: i64,
        overflowchar: Option<char>,
        padchar: char,
        exp_char_opt: Option<char>,
        at_mod: bool,
    ) -> String {
        let Some((neg, raw_digits, raw_exp, is_double)) = Self::extract_sci_digits(val, &self.heap)
        else {
            return self.heap.princ(val);
        };
        let is_zero = raw_digits.len() == 1 && raw_digits[0] == 0;
        let k_i32 = scale.clamp(-64, 64) as i32;
        let sig_count = if let Some(d_val) = frac_opt {
            if k_i32 > 0 {
                if k_i32 as usize <= d_val + 1 {
                    d_val + 1
                } else {
                    k_i32 as usize
                }
            } else {
                d_val.saturating_sub((-k_i32) as usize)
            }
        } else {
            raw_digits.len().max(1)
        };
        let (digits, carry) = if is_zero {
            (vec![0u8; sig_count.max(1)], false)
        } else {
            Self::round_decimal_digits(&raw_digits, sig_count)
        };
        let true_exp = if is_zero {
            0
        } else {
            raw_exp + i32::from(carry)
        };
        let shown_exp = if is_zero { 0 } else { true_exp + 1 - k_i32 };

        let mut body = String::new();
        if neg {
            body.push('-');
        } else if at_mod {
            body.push('+');
        }
        if k_i32 <= 0 {
            let zeros = (-k_i32) as usize;
            let frac_digits = frac_opt.unwrap_or(digits.len() + zeros);
            body.push_str("0.");
            let lead_z = zeros.min(frac_digits);
            for _ in 0..lead_z {
                body.push('0');
            }
            for &dg in digits.iter().take(frac_digits - lead_z) {
                body.push((b'0' + dg) as char);
            }
        } else {
            let int_cnt = k_i32 as usize;
            let d_after = frac_opt.unwrap_or_else(|| digits.len().saturating_sub(int_cnt).max(1));
            for i in 0..int_cnt {
                body.push((b'0' + digits.get(i).copied().unwrap_or(0)) as char);
            }
            body.push('.');
            let total_after = if let Some(d_val) = frac_opt {
                d_val.saturating_sub(int_cnt - 1)
            } else {
                d_after
            };
            if total_after == 0 {
                if frac_opt.is_none() {
                    body.push('0');
                }
            } else {
                for j in 0..total_after {
                    body.push((b'0' + digits.get(int_cnt + j).copied().unwrap_or(0)) as char);
                }
            }
        }
        let exp_ch = exp_char_opt.unwrap_or_else(|| {
            let default_is_double = self
                .cl_special_value("*READ-DEFAULT-FLOAT-FORMAT*")
                .and_then(Value::as_symbol_raw)
                .is_some_and(|sr| {
                    matches!(self.heap.symbols.name(SymbolId(sr)), "DOUBLE-FLOAT" | "LONG-FLOAT")
                });
            if is_double && !default_is_double {
                'd'
            } else if !is_double && default_is_double {
                'f'
            } else {
                'e'
            }
        });
        body.push(exp_ch);
        body.push(if shown_exp < 0 { '-' } else { '+' });
        let exp_digits = shown_exp.abs().to_string();
        let exp_w = exp_opt.unwrap_or(1);
        let exp_overflow = exp_opt.is_some_and(|ew| exp_digits.len() > ew);
        for _ in exp_digits.len()..exp_w {
            body.push('0');
        }
        body.push_str(&exp_digits);

        if let Some(width) = width_opt {
            if let Some(ov) = overflowchar
                && (body.len() > width || exp_overflow)
            {
                return std::iter::repeat_n(ov, width).collect();
            }
            let mut padded = String::new();
            Self::format_push_padded(&mut padded, &body, width, 1, 0, padchar, true);
            return padded;
        }
        body
    }

    pub fn format_control(
        &mut self,
        fmt_str: &str,
        args: &[Value],
    ) -> Result<(String, usize, crate::FormatEscape), ControlSignal> {
        self.format_control_inner(fmt_str, args, None)
    }

    fn format_control_inner(
        &mut self,
        fmt_str: &str,
        args: &[Value],
        outer_remaining: Option<usize>,
    ) -> Result<(String, usize, crate::FormatEscape), ControlSignal> {
        use std::fmt::Write as _;
        let mut out = String::with_capacity(fmt_str.len() + args.len() * 8);
        let bytes = fmt_str.as_bytes();
        let mut pos = 0;
        let mut arg_idx = 0;
        let mut saw_justify = false;
        let mut saw_pprint_dir = false;

        while pos < bytes.len() {
            if let Some(rel_tilde) = fmt_str[pos..].find('~') {
                if rel_tilde > 0 {
                    out.push_str(&fmt_str[pos..pos + rel_tilde]);
                }
                pos += rel_tilde + 1;
            } else {
                out.push_str(&fmt_str[pos..]);
                break;
            }
            if pos >= bytes.len() {
                break;
            }
            // Fast path for unparameterized common directives (~A, ~S, ~D, ~%, ~~).
            match bytes[pos] {
                b'a' | b'A' => {
                    pos += 1;
                    if let Some(&v) = args.get(arg_idx) {
                        arg_idx += 1;
                        self.format_into_with_print_vars(
                            v,
                            &mut out,
                            Some(false),
                            Some(false),
                            None,
                            None,
                            None,
                            None,
                        );
                    }
                    continue;
                }
                b's' | b'S' => {
                    pos += 1;
                    if let Some(&v) = args.get(arg_idx) {
                        arg_idx += 1;
                        let s = self.format_with_print_vars_checked(
                            v,
                            Some(true),
                            None,
                            None,
                            None,
                            None,
                            None,
                            PrintLimitOverride::Inherit,
                            PrintLimitOverride::Inherit,
                            None,
                            None,
                        )?;
                        out.push_str(&s);
                    }
                    continue;
                }
                b'd' | b'D' => {
                    pos += 1;
                    if let Some(&v) = args.get(arg_idx) {
                        arg_idx += 1;
                        if let Some(n) = v.as_fixnum() {
                            let _ = write!(out, "{n}");
                        } else if let Some(n) = self.heap.get_bigint(v) {
                            let _ = write!(out, "{n}");
                        } else {
                            self.format_into_with_print_vars(
                                v,
                                &mut out,
                                Some(false),
                                Some(false),
                                Some(10),
                                Some(false),
                                None,
                                None,
                            );
                        }
                    }
                    continue;
                }
                b'%' => {
                    pos += 1;
                    out.push('\n');
                    continue;
                }
                b'~' => {
                    pos += 1;
                    out.push('~');
                    continue;
                }
                _ => {}
            }
            let (int_params, char_params, colon_mod, at_mod) =
                self.parse_format_prefix(fmt_str, &mut pos, args, &mut arg_idx);
            if pos >= bytes.len() {
                break;
            }
            let dir = fmt_str[pos..].chars().next().unwrap_or('\0');
            pos += dir.len_utf8();

            let param_int = |idx: usize| -> Option<i64> { int_params.get(idx).copied().flatten() };
            let param_char =
                |idx: usize| -> Option<char> { char_params.get(idx).copied().flatten() };

            match dir {
                'a' | 'A' | 's' | 'S' | 'w' | 'W' => {
                    if let Some(&v) = args.get(arg_idx) {
                        arg_idx += 1;
                        let rendered = if colon_mod && v.is_nil() {
                            "()".to_string()
                        } else if matches!(dir, 's' | 'S') {
                            self.format_with_print_vars_checked(
                                v,
                                Some(true),
                                None,
                                None,
                                None,
                                None,
                                None,
                                PrintLimitOverride::Inherit,
                                PrintLimitOverride::Inherit,
                                None,
                                None,
                            )?
                        } else if matches!(dir, 'w' | 'W') {
                            self.format_with_print_vars_checked(
                                v,
                                None,
                                None,
                                None,
                                None,
                                None,
                                None,
                                PrintLimitOverride::Inherit,
                                PrintLimitOverride::Inherit,
                                None,
                                None,
                            )?
                        } else {
                            self.format_with_print_vars(
                                v,
                                Some(false),
                                Some(false),
                                None,
                                None,
                                None,
                                None,
                            )
                        };
                        let mincol = param_int(0).unwrap_or(0).max(0) as usize;
                        let colinc = param_int(1).unwrap_or(1).max(1) as usize;
                        let minpad = param_int(2).unwrap_or(0).max(0) as usize;
                        let padchar = param_char(3).unwrap_or(' ');
                        Self::format_push_padded(
                            &mut out, &rendered, mincol, colinc, minpad, padchar, at_mod,
                        );
                    }
                }
                'd' | 'D' | 'x' | 'X' | 'b' | 'B' | 'o' | 'O' => {
                    if let Some(&v) = args.get(arg_idx) {
                        arg_idx += 1;
                        let radix = match dir {
                            'x' | 'X' => 16,
                            'b' | 'B' => 2,
                            'o' | 'O' => 8,
                            _ => 10,
                        };
                        let mincol = param_int(0).unwrap_or(0).max(0) as usize;
                        let padchar = param_char(1).unwrap_or(' ');
                        let commachar = param_char(2).unwrap_or(',');
                        let comma_interval = param_int(3).unwrap_or(3).max(1) as usize;
                        let rendered = if let Some(n) = self.heap.get_bigint(v) {
                            Self::format_integer_radix(
                                &n,
                                radix,
                                colon_mod,
                                at_mod,
                                commachar,
                                comma_interval,
                            )
                        } else {
                            self.format_with_print_vars(
                                v,
                                Some(false),
                                Some(false),
                                Some(radix),
                                Some(false),
                                None,
                                None,
                            )
                        };
                        Self::format_push_padded(&mut out, &rendered, mincol, 1, 0, padchar, true);
                    }
                }
                'r' | 'R' => {
                    if let Some(&v) = args.get(arg_idx) {
                        arg_idx += 1;
                        if let Some(radix_raw) = param_int(0) {
                            let radix = radix_raw.clamp(2, 36) as u32;
                            let mincol = param_int(1).unwrap_or(0).max(0) as usize;
                            let padchar = param_char(2).unwrap_or(' ');
                            let commachar = param_char(3).unwrap_or(',');
                            let comma_interval = param_int(4).unwrap_or(3).max(1) as usize;
                            let rendered = if let Some(n) = self.heap.get_bigint(v) {
                                Self::format_integer_radix(
                                    &n,
                                    radix,
                                    colon_mod,
                                    at_mod,
                                    commachar,
                                    comma_interval,
                                )
                            } else {
                                self.format_with_print_vars(
                                    v,
                                    Some(false),
                                    Some(false),
                                    Some(radix),
                                    Some(false),
                                    None,
                                    None,
                                )
                            };
                            Self::format_push_padded(
                                &mut out, &rendered, mincol, 1, 0, padchar, true,
                            );
                        } else if let Some(n) = self.heap.get_bigint(v) {
                            if at_mod {
                                if let Some(rom) = Self::format_roman(&n, colon_mod) {
                                    out.push_str(&rom);
                                } else {
                                    out.push_str(&Self::format_integer_radix(
                                        &n, 10, colon_mod, false, ',', 3,
                                    ));
                                }
                            } else {
                                out.push_str(&Self::format_english_int(&n, colon_mod));
                            }
                        } else {
                            self.format_into_with_print_vars(
                                v,
                                &mut out,
                                Some(false),
                                Some(false),
                                Some(10),
                                Some(false),
                                None,
                                None,
                            );
                        }
                    }
                }
                'p' | 'P' => {
                    if colon_mod {
                        arg_idx = arg_idx.saturating_sub(1);
                    }
                    if let Some(&v) = args.get(arg_idx) {
                        arg_idx += 1;
                        let is_one = v.as_fixnum() == Some(1)
                            || self.heap.get_bigint(v).is_some_and(|n| n == BigInt::from_i64(1));
                        if at_mod {
                            out.push_str(if is_one { "y" } else { "ies" });
                        } else {
                            out.push_str(if is_one { "" } else { "s" });
                        }
                    }
                }
                '/' => {
                    if let Some(close_rel) = fmt_str[pos..].find('/') {
                        let spec = &fmt_str[pos..pos + close_rel];
                        pos += close_rel + 1;
                        let spec_up = spec.to_ascii_uppercase();
                        let sym = if let Some((pkg_s, sym_s)) = spec_up.split_once("::") {
                            let pkg = self
                                .heap
                                .symbols
                                .find_package(pkg_s)
                                .unwrap_or(self.heap.symbols.cl_user_pkg);
                            self.heap.symbols.intern_in(pkg, sym_s)
                        } else if let Some((pkg_s, sym_s)) = spec_up.split_once(':') {
                            let pkg = self
                                .heap
                                .symbols
                                .find_package(pkg_s)
                                .unwrap_or(self.heap.symbols.cl_user_pkg);
                            self.heap.symbols.intern_in(pkg, sym_s)
                        } else {
                            self.heap
                                .symbols
                                .intern_in(self.heap.symbols.cl_user_pkg, &spec_up)
                        };
                        let fn_val = self.heap.symbols.get(sym).function;
                        if fn_val == Value::UNBOUND {
                            return Err(self.make_error(
                                "UNDEFINED-FUNCTION",
                                &format!("Undefined ~/.../ function {spec_up}"),
                                Value::from_symbol_raw(sym.0),
                            ));
                        }
                        if let Some(&v) = args.get(arg_idx) {
                            arg_idx += 1;
                            let tmp_idx = self.heap.vectors.len() as u32;
                            self.heap
                                .vectors
                                .push(SpecializedVector::String(String::new()));
                            self.string_stream_modes.insert(tmp_idx, 2);
                            let stream_val = Value::from_vector(1, tmp_idx);
                            let mut call_args = Vec::with_capacity(4 + int_params.len());
                            call_args.push(stream_val);
                            call_args.push(v);
                            call_args.push(if colon_mod { Value::T } else { Value::NIL });
                            call_args.push(if at_mod { Value::T } else { Value::NIL });
                            let n_params = int_params.len().max(char_params.len());
                            for pi in 0..n_params {
                                if let Some(Some(iv)) = int_params.get(pi).copied() {
                                    call_args.push(self.heap.alloc_int(i128::from(iv)));
                                } else if let Some(Some(ch)) = char_params.get(pi).copied() {
                                    call_args.push(Value::from_char(ch));
                                } else {
                                    call_args.push(Value::NIL);
                                }
                            }
                            let mut env = LexicalEnv::new();
                            let call_res = self.apply_function(fn_val, &call_args, &mut env);
                            self.string_stream_modes.remove(&tmp_idx);
                            call_res?;
                            if let Some(SpecializedVector::String(s)) =
                                self.heap.vectors.get(tmp_idx as usize)
                            {
                                out.push_str(s);
                            }
                        }
                    }
                }
                'f' | 'F' => {
                    if let Some(&v) = args.get(arg_idx) {
                        arg_idx += 1;
                        let w = param_int(0).map(|n| n.max(0) as usize);
                        let d = param_int(1).map(|n| n.max(0) as usize);
                        let k = param_int(2).unwrap_or(0);
                        let overflowchar = param_char(3);
                        let padchar = param_char(4).unwrap_or(' ');
                        let val_opt = self.heap.get_real_f64(v);
                        let rendered = if let Some(raw) = val_opt {
                            let scaled = raw * 10f64.powi(k as i32);
                            let mut s = String::new();
                            if at_mod && scaled >= 0.0 {
                                s.push('+');
                            }
                            if let Some(prec) = d {
                                let _ = write!(s, "{scaled:.prec$}");
                            } else {
                                let _ = write!(s, "{scaled}");
                                if !s.contains('.') {
                                    s.push_str(".0");
                                }
                            }
                            s
                        } else {
                            self.heap.princ(v)
                        };
                        if let (Some(width), Some(ov)) = (w, overflowchar)
                            && rendered.chars().count() > width
                        {
                            for _ in 0..width {
                                out.push(ov);
                            }
                        } else {
                            Self::format_push_padded(
                                &mut out,
                                &rendered,
                                w.unwrap_or(0),
                                1,
                                0,
                                padchar,
                                true,
                            );
                        }
                    }
                }
                'e' | 'E' => {
                    if let Some(&v) = args.get(arg_idx) {
                        arg_idx += 1;
                        let w = param_int(0).map(|n| n.max(0) as usize);
                        let d = param_int(1).map(|n| n.max(0) as usize);
                        let e = param_int(2).map(|n| n.max(0) as usize);
                        let k = param_int(3).unwrap_or(1);
                        let overflowchar = param_char(4);
                        let padchar = param_char(5).unwrap_or(' ');
                        let exp_char = param_char(6);
                        out.push_str(&self.format_float_e(
                            v,
                            w,
                            d,
                            e,
                            k,
                            overflowchar,
                            padchar,
                            exp_char,
                            at_mod,
                        ));
                    }
                }
                'g' | 'G' => {
                    if let Some(&v) = args.get(arg_idx) {
                        arg_idx += 1;
                        let w = param_int(0).map(|n| n.max(0) as usize);
                        let d_opt = param_int(1).map(|n| n.max(0) as usize);
                        let e = param_int(2).map(|n| n.max(0) as usize);
                        let k = param_int(3).unwrap_or(1);
                        let overflowchar = param_char(4);
                        let padchar = param_char(5).unwrap_or(' ');
                        let exp_char = param_char(6);
                        if let Some((neg, raw_digits, raw_exp, _)) =
                            Self::extract_sci_digits(v, &self.heap)
                        {
                            let is_zero = raw_digits.len() == 1 && raw_digits[0] == 0;
                            let n_exp = if is_zero { 0 } else { raw_exp + 1 };
                            let d_val = d_opt.unwrap_or(raw_digits.len().max(n_exp.max(0) as usize + 1));
                            if n_exp >= 0 && (n_exp as usize) <= d_val {
                                let dd = d_val.saturating_sub(n_exp as usize);
                                let raw = self.heap.get_real_f64(v).unwrap_or(0.0);
                                let mut s = String::new();
                                if at_mod && !neg {
                                    s.push('+');
                                }
                                let _ = write!(s, "{raw:.dd$}");
                                let ee = e.map_or(4, |ev| ev + 2);
                                for _ in 0..ee {
                                    s.push(' ');
                                }
                                if let (Some(width), Some(ov)) = (w, overflowchar)
                                    && s.chars().count() > width
                                {
                                    for _ in 0..width {
                                        out.push(ov);
                                    }
                                } else {
                                    Self::format_push_padded(
                                        &mut out,
                                        &s,
                                        w.unwrap_or(0),
                                        1,
                                        0,
                                        padchar,
                                        true,
                                    );
                                }
                            } else {
                                out.push_str(&self.format_float_e(
                                    v,
                                    w,
                                    d_opt,
                                    e,
                                    k,
                                    overflowchar,
                                    padchar,
                                    exp_char,
                                    at_mod,
                                ));
                            }
                        } else {
                            out.push_str(&self.heap.princ(v));
                        }
                    }
                }
                '$' => {
                    if let Some(&v) = args.get(arg_idx) {
                        arg_idx += 1;
                        let d = param_int(0).unwrap_or(2).max(0) as usize;
                        let n = param_int(1).unwrap_or(1).max(0) as usize;
                        let w = param_int(2).unwrap_or(0).max(0) as usize;
                        let padchar = param_char(3).unwrap_or(' ');
                        if let Some(raw) = self.heap.get_real_f64(v) {
                            let neg = raw < 0.0;
                            let abs_str = format!("{:.d$}", raw.abs());
                            let (int_part, frac_part) =
                                abs_str.split_once('.').unwrap_or((&abs_str, ""));
                            let mut num_s = String::new();
                            for _ in int_part.len()..n {
                                num_s.push('0');
                            }
                            num_s.push_str(int_part);
                            num_s.push('.');
                            num_s.push_str(frac_part);
                            let sign = if neg {
                                "-"
                            } else if at_mod {
                                "+"
                            } else {
                                ""
                            };
                            if colon_mod {
                                out.push_str(sign);
                                Self::format_push_padded(
                                    &mut out,
                                    &num_s,
                                    w.saturating_sub(sign.len()),
                                    1,
                                    0,
                                    padchar,
                                    true,
                                );
                            } else {
                                let combined = format!("{sign}{num_s}");
                                Self::format_push_padded(&mut out, &combined, w, 1, 0, padchar, true);
                            }
                        } else {
                            out.push_str(&self.heap.princ(v));
                        }
                    }
                }
                'c' | 'C' => {
                    if let Some(&v) = args.get(arg_idx) {
                        arg_idx += 1;
                        if let Some(ch) = v.as_char() {
                            if at_mod {
                                out.push_str(&self.heap.prin1(v));
                            } else if colon_mod {
                                match ch {
                                    ' ' => out.push_str("Space"),
                                    '\n' => out.push_str("Newline"),
                                    '\t' => out.push_str("Tab"),
                                    '\r' => out.push_str("Return"),
                                    '\x08' => out.push_str("Backspace"),
                                    '\x0c' => out.push_str("Page"),
                                    '\x7f' => out.push_str("Rubout"),
                                    '\0' => out.push_str("Nul"),
                                    c if c.is_control() => {
                                        let _ = write!(out, "U+{:04X}", c as u32);
                                    }
                                    c => out.push(c),
                                }
                            } else {
                                out.push(ch);
                            }
                        } else {
                            out.push_str(&self.heap.princ(v));
                        }
                    }
                }
                't' | 'T' => {
                    if colon_mod {
                        saw_pprint_dir = true;
                        if saw_justify {
                            return Err(self.make_error(
                                "ERROR",
                                "Cannot mix ~:T with ~<...~> justification",
                                Value::NIL,
                            ));
                        }
                    }
                    let cur_col = out.rsplit('\n').next().map_or(0, |l| l.chars().count());
                    let colnum = param_int(0).unwrap_or(1).max(0) as usize;
                    let colinc = param_int(1).unwrap_or(1).max(0) as usize;
                    let spaces = if at_mod {
                        let new_col = cur_col + colnum;
                        if colinc == 0 {
                            colnum
                        } else {
                            let rem = new_col % colinc;
                            if rem == 0 {
                                colnum
                            } else {
                                colnum + (colinc - rem)
                            }
                        }
                    } else if cur_col < colnum {
                        colnum - cur_col
                    } else if colinc == 0 {
                        0
                    } else {
                        colinc - ((cur_col - colnum) % colinc)
                    };
                    for _ in 0..spaces {
                        out.push(' ');
                    }
                }
                '%' => {
                    let count = param_int(0).unwrap_or(1).max(0) as usize;
                    for _ in 0..count {
                        out.push('\n');
                    }
                }
                '&' => {
                    let count = param_int(0).unwrap_or(1).max(0) as usize;
                    if count > 0 {
                        if !out.is_empty() && !out.ends_with('\n') {
                            for _ in 0..count {
                                out.push('\n');
                            }
                        } else {
                            for _ in 1..count {
                                out.push('\n');
                            }
                        }
                    }
                }
                '|' => {
                    let count = param_int(0).unwrap_or(1).max(0) as usize;
                    for _ in 0..count {
                        out.push('\x0c');
                    }
                }
                '_' => {
                    saw_pprint_dir = true;
                    if saw_justify {
                        return Err(self.make_error(
                            "ERROR",
                            "Cannot mix ~_ with ~<...~> justification",
                            Value::NIL,
                        ));
                    }
                    // Conditional newline (~_, ~:_, ~@_, ~:@_):
                    // Mandatory newline (~@_) always emits \n when *print-pretty* is true.
                    let pp = self
                        .heap
                        .symbols
                        .find_in(self.heap.symbols.cl_pkg, "*PRINT-PRETTY*")
                        .is_some_and(|s| self.heap.symbols.get(s).value.is_truthy());
                    if pp && at_mod && !colon_mod {
                        out.push('\n');
                    }
                }
                'i' | 'I' => {
                    saw_pprint_dir = true;
                    if saw_justify {
                        return Err(self.make_error(
                            "ERROR",
                            "Cannot mix ~I with ~<...~> justification",
                            Value::NIL,
                        ));
                    }
                    // Pretty-printer indentation directive (~I, ~:I): no-op in flat output.
                }
                '<' => {
                    if let Some((end_tilde, after_end, end_colon, _)) =
                        Self::find_matching_format_close_mods(&fmt_str[pos..], '<', '>')
                    {
                        let body = &fmt_str[pos..pos + end_tilde];
                        pos += after_end;
                        let (segs, seps) = Self::split_format_angle_segments(body);
                        if end_colon {
                            saw_pprint_dir = true;
                            if saw_justify {
                                return Err(self.make_error(
                                    "ERROR",
                                    "Cannot mix ~<...~:> logical block with ~<...~> justification",
                                    Value::NIL,
                                ));
                            }
                            // Logical block (~<...~:>): 1..=3 segments (prefix, body, suffix)
                            if segs.len() > 3 {
                                return Err(self.make_error(
                                    "ERROR",
                                    "Too many clauses in ~<...~:>",
                                    Value::NIL,
                                ));
                            }
                            let (prefix, block_body, suffix) = match segs.len() {
                                1 => (
                                    if colon_mod { "(" } else { "" },
                                    segs[0],
                                    if colon_mod { ")" } else { "" },
                                ),
                                2 => (
                                    segs[0],
                                    segs[1],
                                    if colon_mod { ")" } else { "" },
                                ),
                                _ => (segs[0], segs[1], segs[2]),
                            };
                            if prefix.contains('~') || suffix.contains('~') {
                                return Err(self.make_error(
                                    "ERROR",
                                    "Prefix/suffix in ~<...~:> cannot contain format directives",
                                    Value::NIL,
                                ));
                            }
                            if at_mod {
                                out.push_str(prefix);
                                let (chunk, consumed, _) =
                                    self.format_control_inner(block_body, &args[arg_idx..], None)?;
                                arg_idx += consumed;
                                out.push_str(&chunk);
                                out.push_str(suffix);
                            } else if let Some(&list_arg) = args.get(arg_idx) {
                                arg_idx += 1;
                                if !list_arg.is_list() {
                                    out.push_str(&self.heap.prin1(list_arg));
                                } else {
                                    // Cycle-safe list extraction (avoids infinite loop on circular lists).
                                    let mut items = Vec::new();
                                    let mut cur = list_arg;
                                    let mut seen = std::collections::HashSet::new();
                                    while let Some(cid) = cur.as_cons() {
                                        if !seen.insert(cid) || items.len() >= 10_000 {
                                            break;
                                        }
                                        items.push(self.heap.conses.car(cid));
                                        cur = self.heap.conses.cdr(cid);
                                    }
                                    out.push_str(prefix);
                                    let (chunk, _, _) =
                                        self.format_control_inner(block_body, &items, None)?;
                                    out.push_str(&chunk);
                                    out.push_str(suffix);
                                }
                            }
                        } else {
                            saw_justify = true;
                            if saw_pprint_dir {
                                return Err(self.make_error(
                                    "ERROR",
                                    "Cannot mix ~<...~> justification with pretty-printer directives",
                                    Value::NIL,
                                ));
                            }
                            // Justification (~mincol,colinc,minpad,padchar<...~>)
                            let mincol = param_int(0).unwrap_or(0).max(0) as usize;
                            let colinc = param_int(1).unwrap_or(1).max(1) as usize;
                            let minpad = param_int(2).unwrap_or(0).max(0) as usize;
                            let padchar = param_char(3).unwrap_or(' ');
                            let has_overflow = seps.first().is_some_and(|s| s.0);
                            let mut overflow_text: Option<String> = None;
                            let mut spare_space: usize = 0;
                            let mut line_len: usize = 72;
                            if has_overflow {
                                let raw_p = seps[0].2;
                                let pparts: Vec<&str> = raw_p.split(',').collect();
                                if let Some(p0) = pparts.first().and_then(|s| s.trim().parse::<i64>().ok()) {
                                    spare_space = p0.max(0) as usize;
                                }
                                if let Some(p1) = pparts.get(1).and_then(|s| s.trim().parse::<i64>().ok()) {
                                    line_len = p1.max(0) as usize;
                                }
                            }
                            let mut rendered_segs: Vec<String> = Vec::new();
                            for (si, &seg) in segs.iter().enumerate() {
                                let (chunk, consumed, esc) =
                                    self.format_control_inner(seg, &args[arg_idx..], None)?;
                                arg_idx += consumed;
                                if esc != crate::FormatEscape::None {
                                    break;
                                }
                                if si == 0 && has_overflow {
                                    overflow_text = Some(chunk);
                                } else {
                                    rendered_segs.push(chunk);
                                }
                            }
                            let n = rendered_segs.len();
                            let justified = if n == 0 {
                                std::iter::repeat_n(padchar, mincol).collect::<String>()
                            } else {
                                let left_pad = colon_mod || (n == 1 && !at_mod);
                                let right_pad = at_mod;
                                let total_gaps = (n - 1)
                                    + usize::from(left_pad)
                                    + usize::from(right_pad);
                                let text_len: usize =
                                    rendered_segs.iter().map(|s| s.chars().count()).sum();
                                let min_total_pad = total_gaps * minpad;
                                let base_width = text_len + min_total_pad;
                                let target_width = if base_width <= mincol {
                                    mincol
                                } else {
                                    let extra = base_width - mincol;
                                    mincol + extra.div_ceil(colinc) * colinc
                                };
                                let total_pad = target_width - text_len;
                                let base_gap = total_pad.checked_div(total_gaps).unwrap_or(0);
                                let rem_gap = total_pad.checked_rem(total_gaps).unwrap_or(0);
                                let mut gap_idx = 0usize;
                                let mut push_gap = |buf: &mut String| {
                                    let w = base_gap + usize::from(gap_idx < rem_gap);
                                    gap_idx += 1;
                                    for _ in 0..w {
                                        buf.push(padchar);
                                    }
                                };
                                let mut jbuf = String::with_capacity(target_width);
                                if left_pad {
                                    push_gap(&mut jbuf);
                                }
                                for (si, seg) in rendered_segs.iter().enumerate() {
                                    if si > 0 {
                                        push_gap(&mut jbuf);
                                    }
                                    jbuf.push_str(seg);
                                }
                                if right_pad {
                                    push_gap(&mut jbuf);
                                }
                                jbuf
                            };
                            if let Some(ov) = overflow_text {
                                let cur_col =
                                    out.rsplit('\n').next().map_or(0, |l| l.chars().count());
                                if cur_col + justified.chars().count() + spare_space > line_len {
                                    out.push_str(&ov);
                                }
                            }
                            out.push_str(&justified);
                        }
                    }
                }
                '~' => {
                    let count = param_int(0).unwrap_or(1).max(0) as usize;
                    for _ in 0..count {
                        out.push('~');
                    }
                }
                '*' => {
                    let count = param_int(0).unwrap_or(1).max(0) as usize;
                    if at_mod {
                        arg_idx = count.min(args.len());
                    } else if colon_mod {
                        arg_idx = arg_idx.saturating_sub(count);
                    } else {
                        arg_idx = (arg_idx + count).min(args.len());
                    }
                }
                '^' => {
                    let pcount = int_params.len().max(char_params.len());
                    let pval = |idx: usize| -> Option<i64> {
                        param_int(idx).or_else(|| param_char(idx).map(|c| i64::from(c as u32)))
                    };
                    let should_escape = match pcount {
                        0 => {
                            if colon_mod {
                                outer_remaining.is_some_and(|r| r == 0)
                            } else {
                                arg_idx >= args.len()
                            }
                        }
                        1 => pval(0) == Some(0),
                        2 => matches!((pval(0), pval(1)), (Some(a), Some(b)) if a == b),
                        _ => {
                            matches!((pval(0), pval(1), pval(2)), (Some(a), Some(b), Some(c)) if a <= b && b <= c)
                        }
                    };
                    if should_escape {
                        let kind = if colon_mod {
                            crate::FormatEscape::UpColon
                        } else {
                            crate::FormatEscape::Up
                        };
                        return Ok((out, arg_idx, kind));
                    }
                }
                '(' => {
                    if let Some((end_tilde, after_end, _, _)) =
                        Self::find_matching_format_close_mods(&fmt_str[pos..], '(', ')')
                    {
                        let body = &fmt_str[pos..pos + end_tilde];
                        pos += after_end;
                        let (chunk, consumed, esc) =
                            self.format_control_inner(body, &args[arg_idx..], outer_remaining)?;
                        arg_idx += consumed;
                        out.push_str(&Self::format_apply_case(&chunk, colon_mod, at_mod));
                        if esc != crate::FormatEscape::None {
                            return Ok((out, arg_idx, esc));
                        }
                    }
                }
                '?' => {
                    if let Some(&ctrl_val) = args.get(arg_idx) {
                        arg_idx += 1;
                        if let Some(ctrl_str) = self.heap.get_str(ctrl_val) {
                            if at_mod {
                                let (chunk, consumed, _) =
                                    self.format_control_inner(&ctrl_str, &args[arg_idx..], None)?;
                                arg_idx += consumed;
                                out.push_str(&chunk);
                            } else if let Some(&arg_list_val) = args.get(arg_idx) {
                                arg_idx += 1;
                                let sub_args =
                                    self.heap.list_to_vec(arg_list_val).unwrap_or_default();
                                let (chunk, _, _) =
                                    self.format_control_inner(&ctrl_str, &sub_args, None)?;
                                out.push_str(&chunk);
                            }
                        } else {
                            // Callable format function (e.g. from FORMATTER)
                            let s_idx = self.heap.vectors.len() as u32;
                            self.heap
                                .vectors
                                .push(SpecializedVector::String(String::new()));
                            self.string_stream_modes.insert(s_idx, 2);
                            let stream_val = Value::from_vector(1, s_idx);
                            let mut tmp_env = LexicalEnv::new();
                            if at_mod {
                                let mut call_args = Vec::with_capacity(1 + args.len() - arg_idx);
                                call_args.push(stream_val);
                                call_args.extend_from_slice(&args[arg_idx..]);
                                let tail_val =
                                    self.apply_function(ctrl_val, &call_args, &mut tmp_env)?;
                                let rem_len = self
                                    .heap
                                    .list_to_vec(tail_val)
                                    .map_or(0, |v| v.len());
                                let avail = args.len() - arg_idx;
                                arg_idx += avail.saturating_sub(rem_len);
                            } else if let Some(&arg_list_val) = args.get(arg_idx) {
                                arg_idx += 1;
                                let sub_args =
                                    self.heap.list_to_vec(arg_list_val).unwrap_or_default();
                                let mut call_args = Vec::with_capacity(1 + sub_args.len());
                                call_args.push(stream_val);
                                call_args.extend_from_slice(&sub_args);
                                let _ = self.apply_function(ctrl_val, &call_args, &mut tmp_env)?;
                            }
                            if let Some(SpecializedVector::String(chunk)) =
                                self.heap.vectors.get(s_idx as usize)
                            {
                                out.push_str(chunk);
                            }
                        }
                    }
                }
                '{' => {
                    if let Some((end_tilde, after_end, end_colon, _)) =
                        Self::find_matching_format_close_mods(&fmt_str[pos..], '{', '}')
                    {
                        let raw_body = &fmt_str[pos..pos + end_tilde];
                        pos += after_end;
                        let dyn_body = if raw_body.is_empty() {
                            if let Some(&cv) = args.get(arg_idx) {
                                arg_idx += 1;
                                self.heap.get_str(cv)
                            } else {
                                None
                            }
                        } else {
                            None
                        };
                        let body = dyn_body.as_deref().unwrap_or(raw_body);
                        let max_iters = param_int(0).map(|n| n.max(0) as usize);
                        let allow_run = |iter: usize| max_iters.is_none_or(|m| iter < m);
                        match (colon_mod, at_mod) {
                            (false, true) => {
                                let mut iter = 0usize;
                                let mut forced = end_colon && arg_idx >= args.len();
                                while allow_run(iter) && (arg_idx < args.len() || forced) {
                                    forced = false;
                                    let rem_len = args.len().saturating_sub(arg_idx);
                                    let (chunk, consumed, esc) =
                                        self.format_control_inner(body, &args[arg_idx..], None)?;
                                    out.push_str(&chunk);
                                    arg_idx += consumed;
                                    iter += 1;
                                    if esc != crate::FormatEscape::None
                                        || (consumed == 0 && arg_idx >= args.len() && rem_len == 0)
                                        || (consumed == 0 && arg_idx < args.len())
                                    {
                                        break;
                                    }
                                }
                            }
                            (false, false) => {
                                if let Some(&list_arg) = args.get(arg_idx) {
                                    arg_idx += 1;
                                    let items =
                                        self.heap.list_to_vec(list_arg).unwrap_or_default();
                                    let mut sub_idx = 0usize;
                                    let mut iter = 0usize;
                                    let mut forced = end_colon && items.is_empty();
                                    while allow_run(iter) && (sub_idx < items.len() || forced) {
                                        forced = false;
                                        let (chunk, consumed, esc) = self.format_control_inner(
                                            body,
                                            &items[sub_idx..],
                                            None,
                                        )?;
                                        out.push_str(&chunk);
                                        sub_idx += consumed;
                                        iter += 1;
                                        if esc != crate::FormatEscape::None || consumed == 0 {
                                            break;
                                        }
                                    }
                                }
                            }
                            (true, false) => {
                                if let Some(&list_arg) = args.get(arg_idx) {
                                    arg_idx += 1;
                                    let sublists =
                                        self.heap.list_to_vec(list_arg).unwrap_or_default();
                                    if sublists.is_empty() && end_colon && allow_run(0) {
                                        let (chunk, _, _) =
                                            self.format_control_inner(body, &[], Some(0))?;
                                        out.push_str(&chunk);
                                    } else {
                                        for (iter, &sub_val) in sublists.iter().enumerate() {
                                            if !allow_run(iter) {
                                                break;
                                            }
                                            let sub_items = self
                                                .heap
                                                .list_to_vec(sub_val)
                                                .unwrap_or_default();
                                            let rem_outer = sublists.len().saturating_sub(iter + 1);
                                            let (chunk, _, esc) = self.format_control_inner(
                                                body,
                                                &sub_items,
                                                Some(rem_outer),
                                            )?;
                                            out.push_str(&chunk);
                                            if esc == crate::FormatEscape::UpColon {
                                                break;
                                            }
                                        }
                                    }
                                }
                            }
                            (true, true) => {
                                if arg_idx >= args.len() && end_colon && allow_run(0) {
                                    let (chunk, _, _) =
                                        self.format_control_inner(body, &[], Some(0))?;
                                    out.push_str(&chunk);
                                } else {
                                    let mut iter = 0usize;
                                    while allow_run(iter) && arg_idx < args.len() {
                                        let sub_val = args[arg_idx];
                                        arg_idx += 1;
                                        let sub_items =
                                            self.heap.list_to_vec(sub_val).unwrap_or_default();
                                        let rem_outer = args.len().saturating_sub(arg_idx);
                                        let (chunk, _, esc) = self.format_control_inner(
                                            body,
                                            &sub_items,
                                            Some(rem_outer),
                                        )?;
                                        out.push_str(&chunk);
                                        iter += 1;
                                        if esc == crate::FormatEscape::UpColon {
                                            break;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                '[' => {
                    if let Some((end_tilde, after_end, _, _)) =
                        Self::find_matching_format_close_mods(&fmt_str[pos..], '[', ']')
                    {
                        let body = &fmt_str[pos..pos + end_tilde];
                        pos += after_end;
                        let (clauses, default_clause) = Self::split_format_clauses(body);
                        if at_mod {
                            if let Some(&cond_arg) = args.get(arg_idx) {
                                if !cond_arg.is_nil() {
                                    if let Some(&chosen) = clauses.first() {
                                        let (chunk, consumed, esc) = self.format_control_inner(
                                            chosen,
                                            &args[arg_idx..],
                                            outer_remaining,
                                        )?;
                                        out.push_str(&chunk);
                                        arg_idx += consumed;
                                        if esc != crate::FormatEscape::None {
                                            return Ok((out, arg_idx, esc));
                                        }
                                    }
                                } else {
                                    arg_idx += 1;
                                }
                            }
                        } else if colon_mod {
                            if let Some(&cond_arg) = args.get(arg_idx) {
                                arg_idx += 1;
                                let branch_idx = usize::from(cond_arg.is_truthy());
                                if let Some(&chosen) = clauses.get(branch_idx) {
                                    let (chunk, consumed, esc) = self.format_control_inner(
                                        chosen,
                                        &args[arg_idx..],
                                        outer_remaining,
                                    )?;
                                    out.push_str(&chunk);
                                    arg_idx += consumed;
                                    if esc != crate::FormatEscape::None {
                                        return Ok((out, arg_idx, esc));
                                    }
                                }
                            }
                        } else {
                            let idx_opt = if let Some(p) = param_int(0) {
                                Some(p)
                            } else if let Some(&cond_arg) = args.get(arg_idx) {
                                arg_idx += 1;
                                self.heap.get_int(cond_arg).map(|n| n as i64)
                            } else {
                                None
                            };
                            let chosen_opt = idx_opt
                                .and_then(|idx| {
                                    if idx >= 0 {
                                        clauses.get(idx as usize).copied()
                                    } else {
                                        None
                                    }
                                })
                                .or(default_clause);
                            if let Some(chosen) = chosen_opt {
                                let (chunk, consumed, esc) = self.format_control_inner(
                                    chosen,
                                    &args[arg_idx..],
                                    outer_remaining,
                                )?;
                                out.push_str(&chunk);
                                arg_idx += consumed;
                                if esc != crate::FormatEscape::None {
                                    return Ok((out, arg_idx, esc));
                                }
                            }
                        }
                    }
                }
                '\n' => {
                    // ANSI CL §22.3.9.3:
                    // ~\n  : ignore newline and following horizontal whitespace
                    // ~:\n : ignore newline, keep following whitespace
                    // ~@\n : emit newline, ignore following horizontal whitespace
                    if colon_mod {
                        // Keep all following whitespace untouched.
                    } else if at_mod {
                        out.push('\n');
                        while pos < bytes.len()
                            && bytes[pos].is_ascii_whitespace()
                            && bytes[pos] != b'\n'
                        {
                            pos += 1;
                        }
                    } else {
                        while pos < bytes.len()
                            && bytes[pos].is_ascii_whitespace()
                            && bytes[pos] != b'\n'
                        {
                            pos += 1;
                        }
                    }
                }
                other => out.push(other),
            }
        }
        Ok((out, arg_idx, crate::FormatEscape::None))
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

    fn sequence_elements(&mut self, seq: Value) -> Result<Vec<Value>, ControlSignal> {
        if seq.is_list() {
            return self
                .heap
                .list_to_vec(seq)
                .map_err(|m| self.make_error("TYPE-ERROR", &m, seq));
        }
        if let Some(s) = self.heap.get_str(seq) {
            let active = self
                .heap
                .vector_active_len(seq)
                .unwrap_or_else(|| s.chars().count());
            return Ok(s.chars().take(active).map(Value::from_char).collect());
        }
        if let Some((_, v_idx)) = seq.as_vector() {
            let active = self.heap.vector_active_len(seq).unwrap_or(0);
            return match self.heap.vectors[v_idx as usize].clone() {
                SpecializedVector::General(v) => Ok(v.into_iter().take(active).collect()),
                SpecializedVector::I32(v) => Ok(v
                    .into_iter()
                    .take(active)
                    .map(|n| Value::from_fixnum(i64::from(n)))
                    .collect()),
                SpecializedVector::U8(v) => Ok(v
                    .into_iter()
                    .take(active)
                    .map(|n| Value::from_fixnum(i64::from(n)))
                    .collect()),
                SpecializedVector::F64(v) => Ok(v
                    .into_iter()
                    .take(active)
                    .map(|f| self.heap.alloc_f64(f))
                    .collect()),
                SpecializedVector::String(_) => Ok(Vec::new()),
            };
        }
        Err(self.make_error("TYPE-ERROR", "Expected SEQUENCE", seq))
    }

    /// Parse `(LIST | STRING | VECTOR | (VECTOR elem) ...)` into `(base_type, optional_elem_type)`.
    fn parse_seq_type_spec(&mut self, result_type: Value) -> (String, Option<String>) {
        let expanded = self.expand_type_spec(result_type).unwrap_or(result_type);
        if let Some(s_raw) = expanded.as_symbol_raw() {
            (self.heap.symbols.name(SymbolId(s_raw)).to_string(), None)
        } else if let Ok(parts) = self.heap.list_to_vec(expanded)
            && !parts.is_empty()
        {
            let head = parts[0]
                .as_symbol_raw()
                .map(|s| self.heap.symbols.name(SymbolId(s)).to_string())
                .unwrap_or_default();
            let elem = parts.get(1).and_then(|&v| {
                let ev = self.expand_type_spec(v).unwrap_or(v);
                ev.as_symbol_raw()
                    .map(|s| self.heap.symbols.name(SymbolId(s)).to_string())
            });
            (head, elem)
        } else {
            (String::new(), None)
        }
    }

    pub(crate) fn fast_position2(
        &mut self,
        item: Value,
        seq: Value,
    ) -> Result<Value, ControlSignal> {
        let not_displaced = seq.as_vector().is_none_or(|(_, idx)| {
            self.heap
                .vector_meta
                .get(&idx)
                .is_none_or(|m| m.displaced_to.is_none())
        });
        if not_displaced
            && let Some(found) = self.heap.with_str(seq, |s| {
                let ch = item.as_char()?;
                if s.is_ascii() && ch.is_ascii() {
                    s.as_bytes().iter().position(|&b| b == ch as u8)
                } else {
                    s.chars().position(|c| c == ch)
                }
            })
        {
            return Ok(found.map_or(Value::NIL, |idx| Value::from_fixnum(idx as i64)));
        }
        self.eval_seq_search_common::<true, false, false>(&[item, seq], false)
    }

    fn eval_seq_fast_len(&self, seq: Value) -> Option<usize> {
        let not_displaced = seq.as_vector().is_none_or(|(_, idx)| {
            self.heap
                .vector_meta
                .get(&idx)
                .is_none_or(|m| m.displaced_to.is_none())
        });
        if !not_displaced {
            return None;
        }
        match seq.tag() {
            Tag::ShortStr => self
                .heap
                .with_str(seq, |s| if s.is_ascii() { Some(s.len()) } else { None })
                .flatten(),
            Tag::Vector => {
                let (sub, v_idx) = seq.as_vector()?;
                if sub == 9 {
                    return None;
                }
                match &self.heap.vectors[v_idx as usize] {
                    SpecializedVector::String(s) => {
                        if s.is_ascii() {
                            Some(self.heap.vector_active_len(seq).unwrap_or(s.len()))
                        } else {
                            None
                        }
                    }
                    SpecializedVector::General(v) => {
                        Some(self.heap.vector_active_len(seq).unwrap_or(v.len()))
                    }
                    SpecializedVector::U8(v) => {
                        Some(self.heap.vector_active_len(seq).unwrap_or(v.len()))
                    }
                    SpecializedVector::I32(v) => {
                        Some(self.heap.vector_active_len(seq).unwrap_or(v.len()))
                    }
                    SpecializedVector::F64(_) => None,
                }
            }
            _ => None,
        }
    }

    fn eval_seq_elem_at(&self, seq: Value, idx: usize) -> Option<Value> {
        match seq.tag() {
            Tag::ShortStr => self
                .heap
                .with_str(seq, |s| {
                    s.as_bytes().get(idx).map(|&b| Value::from_char(b as char))
                })
                .flatten(),
            Tag::Vector => {
                let (_, v_idx) = seq.as_vector()?;
                match &self.heap.vectors[v_idx as usize] {
                    SpecializedVector::String(s) => {
                        s.as_bytes().get(idx).map(|&b| Value::from_char(b as char))
                    }
                    SpecializedVector::General(v) => v.get(idx).copied(),
                    SpecializedVector::U8(v) => {
                        v.get(idx).map(|&b| Value::from_fixnum(i64::from(b)))
                    }
                    SpecializedVector::I32(v) => {
                        v.get(idx).map(|&n| Value::from_fixnum(i64::from(n)))
                    }
                    SpecializedVector::F64(_) => None,
                }
            }
            _ => None,
        }
    }

    fn seq_kw_kind(&self, val: Value) -> Option<u8> {
        if let Some(sym_raw) = val.as_symbol_raw() {
            let raw = self.heap.symbols.name(SymbolId(sym_raw));
            let s = raw
                .strip_prefix(':')
                .or_else(|| raw.strip_prefix("GENSYM::"))
                .unwrap_or(raw);
            return if s.eq_ignore_ascii_case("FROM-END") {
                Some(0)
            } else if s.eq_ignore_ascii_case("START") {
                Some(1)
            } else if s.eq_ignore_ascii_case("END") {
                Some(2)
            } else if s.eq_ignore_ascii_case("KEY") {
                Some(3)
            } else if s.eq_ignore_ascii_case("TEST") {
                Some(4)
            } else if s.eq_ignore_ascii_case("TEST-NOT") {
                Some(5)
            } else {
                None
            };
        }
        match self.designator_str(val).as_str() {
            "FROM-END" => Some(0),
            "START" => Some(1),
            "END" => Some(2),
            "KEY" => Some(3),
            "TEST" => Some(4),
            "TEST-NOT" => Some(5),
            _ => None,
        }
    }

    fn seq_item_matches<const NEGATE: bool>(
        &mut self,
        query: Value,
        item: Value,
        pred: Option<Value>,
        key_fn: Option<Value>,
        test_fn: Option<(Value, bool)>,
        env: &mut LexicalEnv,
    ) -> Result<bool, ControlSignal> {
        let target = if let Some(kf) = key_fn {
            self.call_function_fast(kf, &[item])?
        } else {
            item
        };
        let matched = if let Some(p) = pred {
            self.call_function_fast(p, &[target])?.is_truthy()
        } else if let Some((tf, inv)) = test_fn {
            let raw = self.call_function_fast(tf, &[query, target])?.is_truthy();
            if inv { !raw } else { raw }
        } else {
            self.values_eql(query, target)
        };
        let _ = env;
        Ok(if NEGATE { !matched } else { matched })
    }

    fn eval_seq_search_common<const WANT_POS: bool, const COUNT_ONLY: bool, const NEGATE: bool>(
        &mut self,
        args: &[Value],
        by_predicate: bool,
    ) -> Result<Value, ControlSignal> {
        if args.len() < 2 || !(args.len() - 2).is_multiple_of(2) {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                "Sequence search requires item/predicate, sequence, and keyword pairs",
                Value::NIL,
            ));
        }
        let allowed_kws: &[&str] = if by_predicate {
            &["FROM-END", "START", "END", "KEY"]
        } else {
            &["FROM-END", "TEST", "TEST-NOT", "START", "END", "KEY"]
        };
        self.validate_keyword_args(&args[2..], allowed_kws)?;
        let mut from_end_opt: Option<bool> = None;
        let mut start_opt: Option<usize> = None;
        let mut end_seen = false;
        let mut end_opt: Option<usize> = None;
        let mut key_seen = false;
        let mut key_fn: Option<Value> = None;
        let mut test_fn: Option<(Value, bool)> = None;
        for pair in args.get(2..).unwrap_or(&[]).as_chunks::<2>().0 {
            match self.seq_kw_kind(pair[0]) {
                Some(0) if from_end_opt.is_none() => from_end_opt = Some(pair[1].is_truthy()),
                Some(1) if start_opt.is_none() => {
                    start_opt = pair[1].as_fixnum().map(|n| n.max(0) as usize);
                }
                Some(2) if !end_seen => {
                    end_seen = true;
                    if !pair[1].is_nil() {
                        end_opt = pair[1].as_fixnum().map(|n| n.max(0) as usize);
                    }
                }
                Some(3) if !key_seen => {
                    key_seen = true;
                    if !pair[1].is_nil() {
                        key_fn = Some(self.resolve_callable(pair[1])?);
                    }
                }
                Some(4) if test_fn.is_none() => {
                    if !pair[1].is_nil() {
                        test_fn = Some((self.resolve_callable(pair[1])?, false));
                    }
                }
                Some(5) if test_fn.is_none() => {
                    if !pair[1].is_nil() {
                        test_fn = Some((self.resolve_callable(pair[1])?, true));
                    }
                }
                _ => {}
            }
        }
        let from_end = from_end_opt.unwrap_or(false);
        let pred = if by_predicate {
            Some(self.resolve_callable(args[0])?)
        } else {
            None
        };
        let mut env = LexicalEnv::new();
        let mut count = 0_i64;
        let fast_len = self.eval_seq_fast_len(args[1]);
        if fast_len.is_none() && !from_end && args[1].is_cons() {
            let start = start_opt.unwrap_or(0);
            let end = end_opt.unwrap_or(usize::MAX);
            if start < end {
                let mut cur = args[1];
                let mut idx = 0_usize;
                while idx < start
                    && let Some(cid) = cur.as_cons()
                {
                    cur = self.heap.conses.cdr(cid);
                    idx += 1;
                }
                while idx < end
                    && let Some(cid) = cur.as_cons()
                {
                    let item = self.heap.conses.car(cid);
                    cur = self.heap.conses.cdr(cid);
                    if self.seq_item_matches::<NEGATE>(
                        args[0], item, pred, key_fn, test_fn, &mut env,
                    )? {
                        if COUNT_ONLY {
                            count += 1;
                        } else if WANT_POS {
                            return Ok(Value::from_fixnum(idx as i64));
                        } else {
                            return Ok(item);
                        }
                    }
                    idx += 1;
                }
                if idx < end && !cur.is_nil() && !cur.is_cons() {
                    return Err(self.make_error("TYPE-ERROR", "Proper list expected", args[1]));
                }
            }
            return Ok(if COUNT_ONLY {
                Value::from_fixnum(count)
            } else {
                Value::NIL
            });
        }
        let items_vec;
        let items: &[Value] = if fast_len.is_some() {
            &[]
        } else {
            items_vec = self.sequence_elements(args[1])?;
            &items_vec
        };
        let total_len = fast_len.unwrap_or(items.len());
        let start = start_opt.unwrap_or(0).min(total_len);
        let end = end_opt.unwrap_or(total_len).min(total_len).max(start);
        let steps = end - start;
        for step in 0..steps {
            let idx = if from_end {
                end - 1 - step
            } else {
                start + step
            };
            let item = if fast_len.is_some() {
                self.eval_seq_elem_at(args[1], idx)
                    .ok_or_else(|| self.make_error("INDEX-ERROR", "Index out of bounds", args[1]))?
            } else {
                items[idx]
            };
            if self.seq_item_matches::<NEGATE>(args[0], item, pred, key_fn, test_fn, &mut env)? {
                if COUNT_ONLY {
                    count += 1;
                } else if WANT_POS {
                    return Ok(Value::from_fixnum(idx as i64));
                } else {
                    return Ok(item);
                }
            }
        }
        Ok(if COUNT_ONLY {
            Value::from_fixnum(count)
        } else {
            Value::NIL
        })
    }

    fn eval_seq_remove_common(
        &mut self,
        args: &[Value],
        by_predicate: bool,
        invert_pred: bool,
    ) -> Result<Value, ControlSignal> {
        if args.len() < 2 || !(args.len() - 2).is_multiple_of(2) {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                "REMOVE/DELETE expects item/predicate, sequence, and keyword pairs",
                Value::NIL,
            ));
        }
        let allowed_kws: &[&str] = if by_predicate {
            &["FROM-END", "START", "END", "COUNT", "KEY"]
        } else {
            &["FROM-END", "TEST", "TEST-NOT", "START", "END", "COUNT", "KEY"]
        };
        self.validate_keyword_args(&args[2..], allowed_kws)?;
        let seq = args[1];
        let items = self.sequence_elements(seq)?;
        let mut from_end_opt: Option<bool> = None;
        let mut start_opt: Option<usize> = None;
        let mut end_seen = false;
        let mut end_opt: Option<usize> = None;
        let mut count_seen = false;
        let mut count_opt: Option<usize> = None;
        let mut key_seen = false;
        let mut key_fn: Option<Value> = None;
        let mut test_fn: Option<(Value, bool)> = None;
        for pair in args.get(2..).unwrap_or(&[]).as_chunks::<2>().0 {
            match self.designator_str(pair[0]).as_str() {
                "FROM-END" if from_end_opt.is_none() => from_end_opt = Some(pair[1].is_truthy()),
                "START" if start_opt.is_none() => {
                    start_opt = pair[1].as_fixnum().map(|n| n.max(0) as usize);
                }
                "END" if !end_seen => {
                    end_seen = true;
                    if !pair[1].is_nil() {
                        end_opt = pair[1].as_fixnum().map(|n| n.max(0) as usize);
                    }
                }
                "COUNT" if !count_seen => {
                    count_seen = true;
                    if !pair[1].is_nil() {
                        count_opt = Some(pair[1].as_fixnum().unwrap_or(0).max(0) as usize);
                    }
                }
                "KEY" if !key_seen => {
                    key_seen = true;
                    if !pair[1].is_nil() {
                        key_fn = Some(self.resolve_callable(pair[1])?);
                    }
                }
                "TEST" if test_fn.is_none() => {
                    if !pair[1].is_nil() {
                        test_fn = Some((self.resolve_callable(pair[1])?, false));
                    }
                }
                "TEST-NOT" if test_fn.is_none() => {
                    if !pair[1].is_nil() {
                        test_fn = Some((self.resolve_callable(pair[1])?, true));
                    }
                }
                _ => {}
            }
        }
        let from_end = from_end_opt.unwrap_or(false);
        let pred = if by_predicate {
            Some(self.resolve_callable(args[0])?)
        } else {
            None
        };
        let start = start_opt.unwrap_or(0).min(items.len());
        let end = end_opt.unwrap_or(items.len()).min(items.len()).max(start);
        let mut remove_flags = vec![false; items.len()];
        let mut env = LexicalEnv::new();
        let mut removed = 0usize;
        let max_remove = count_opt.unwrap_or(usize::MAX);
        let indices: Box<dyn Iterator<Item = usize>> = if from_end {
            Box::new((start..end).rev())
        } else {
            Box::new(start..end)
        };
        for idx in indices {
            if removed >= max_remove {
                break;
            }
            let item = items[idx];
            let target = if let Some(kf) = key_fn {
                self.apply_function(kf, &[item], &mut env)?
            } else {
                item
            };
            let matched = if let Some(p) = pred {
                let raw = self.apply_function(p, &[target], &mut env)?.is_truthy();
                if invert_pred { !raw } else { raw }
            } else if let Some((tf, inv)) = test_fn {
                let raw = self
                    .apply_function(tf, &[args[0], target], &mut env)?
                    .is_truthy();
                if inv { !raw } else { raw }
            } else {
                self.values_eql(args[0], target)
            };
            if matched {
                remove_flags[idx] = true;
                removed += 1;
            }
        }
        let kept: Vec<Value> = items
            .into_iter()
            .zip(remove_flags)
            .filter_map(|(v, rm)| (!rm).then_some(v))
            .collect();
        if seq.is_list() {
            Ok(self.heap.list(&kept))
        } else if self.heap.get_str(seq).is_some() {
            let s: String = kept.into_iter().filter_map(Value::as_char).collect();
            Ok(self.heap.alloc_str(&s))
        } else {
            Ok(self.heap.alloc_vector(kept))
        }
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
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "CAR requires 1 argument", Value::NIL));
            }
            vm.heap
                .car(args[0])
                .map_err(|m| vm.make_error("TYPE-ERROR", &m, args[0]))
        });
        self.def_builtin("CDR", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "CDR requires 1 argument", Value::NIL));
            }
            vm.heap
                .cdr(args[0])
                .map_err(|m| vm.make_error("TYPE-ERROR", &m, args[0]))
        });
        self.def_builtin("FIRST", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "FIRST requires 1 argument", Value::NIL));
            }
            vm.heap
                .car(args[0])
                .map_err(|m| vm.make_error("TYPE-ERROR", &m, args[0]))
        });
        self.def_builtin("REST", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "REST requires 1 argument", Value::NIL));
            }
            vm.heap
                .cdr(args[0])
                .map_err(|m| vm.make_error("TYPE-ERROR", &m, args[0]))
        });
        self.def_builtin("RPLACA", |vm, args| {
            if args.len() != 2 {
                return Err(vm.make_error("PROGRAM-ERROR", "RPLACA requires 2 arguments", Value::NIL));
            }
            let Some(cid) = args[0].as_cons() else {
                return Err(vm.make_error("TYPE-ERROR", "RPLACA requires a CONS", args[0]));
            };
            let old_val = vm.heap.conses.car(cid);
            vm.heap.conses.set_car(cid, args[1]);
            if (vm.debug_flags & DEBUG_FLAG_RECORD) != 0 {
                vm.record_heap_write(format!("CONS#{}.CAR", cid.index), old_val, args[1])?;
            }
            Ok(args[0])
        });
        self.def_builtin("RPLACD", |vm, args| {
            if args.len() != 2 {
                return Err(vm.make_error("PROGRAM-ERROR", "RPLACD requires 2 arguments", Value::NIL));
            }
            let Some(cid) = args[0].as_cons() else {
                return Err(vm.make_error("TYPE-ERROR", "RPLACD requires a CONS", args[0]));
            };
            let old_val = vm.heap.conses.cdr(cid);
            vm.heap.conses.set_cdr(cid, args[1]);
            if (vm.debug_flags & DEBUG_FLAG_RECORD) != 0 {
                vm.record_heap_write(format!("CONS#{}.CDR", cid.index), old_val, args[1])?;
            }
            Ok(args[0])
        });
        self.def_builtin("LIST", |vm, args| Ok(vm.heap.list(args)));
        self.def_builtin("LIST*", |vm, args| {
            let Some((&last, prefix)) = args.split_last() else {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "LIST* requires at least 1 argument",
                    Value::NIL,
                ));
            };
            let mut acc = last;
            for &item in prefix.iter().rev() {
                acc = vm.heap.cons(item, acc);
            }
            Ok(acc)
        });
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
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "REVERSE requires 1 argument", Value::NIL));
            }
            vm.reverse_value(args[0])
        });
        self.def_builtin("LENGTH", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "LENGTH requires 1 argument", Value::NIL));
            }
            vm.seq_length(args[0])
        });
        self.def_builtin("NTH", |vm, args| {
            if args.len() != 2 {
                return Err(vm.make_error("PROGRAM-ERROR", "NTH requires 2 arguments", Value::NIL));
            }
            vm.list_nth(args[0], args[1])
        });

        // Type Predicates & Equality
        self.def_builtin("EQ", |vm, args| {
            if args.len() != 2 {
                return Err(vm.make_error("PROGRAM-ERROR", "EQ requires 2 arguments", Value::NIL));
            }
            Ok(if args[0] == args[1] {
                Value::T
            } else {
                Value::NIL
            })
        });
        self.def_builtin("EQL", |vm, args| {
            if args.len() != 2 {
                return Err(vm.make_error("PROGRAM-ERROR", "EQL requires 2 arguments", Value::NIL));
            }
            Ok(if vm.values_eql(args[0], args[1]) {
                Value::T
            } else {
                Value::NIL
            })
        });
        self.def_builtin("EQUAL", |vm, args| {
            if args.len() != 2 {
                return Err(vm.make_error("PROGRAM-ERROR", "EQUAL requires 2 arguments", Value::NIL));
            }
            Ok(if vm.values_equal(args[0], args[1]) {
                Value::T
            } else {
                Value::NIL
            })
        });
        self.def_builtin("NULL", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "NULL requires 1 argument", Value::NIL));
            }
            Ok(if args[0].is_nil() {
                Value::T
            } else {
                Value::NIL
            })
        });
        self.def_builtin("NOT", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "NOT requires 1 argument", Value::NIL));
            }
            Ok(if args[0].is_nil() {
                Value::T
            } else {
                Value::NIL
            })
        });
        self.def_builtin("ATOM", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "ATOM requires 1 argument", Value::NIL));
            }
            Ok(if args[0].is_atom() {
                Value::T
            } else {
                Value::NIL
            })
        });
        self.def_builtin("CONSP", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "CONSP requires 1 argument", Value::NIL));
            }
            Ok(if args[0].is_cons() {
                Value::T
            } else {
                Value::NIL
            })
        });
        self.def_builtin("LISTP", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "LISTP requires 1 argument", Value::NIL));
            }
            Ok(if args[0].is_list() {
                Value::T
            } else {
                Value::NIL
            })
        });
        self.def_builtin("ENDP", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "ENDP requires 1 argument", Value::NIL));
            }
            let v = args[0];
            if v.is_nil() {
                Ok(Value::T)
            } else if v.is_cons() {
                Ok(Value::NIL)
            } else {
                Err(vm.make_error("TYPE-ERROR", "ENDP expects a LIST", v))
            }
        });
        self.def_builtin_in_pkg("RUCL-RUNTIME", "LOOP-HT-PAIRS", |vm, args| {
            let ht_val = args.first().copied().unwrap_or(Value::NIL);
            let Some(ht_id) = vm.heap.hash_table_id(ht_val) else {
                return Err(vm.make_error("TYPE-ERROR", "Expected HASH-TABLE", ht_val));
            };
            let entries: Vec<(Value, Value)> = vm.heap.hash_tables[ht_id].iter().collect();
            let mut list = Value::NIL;
            for (k, v) in entries.into_iter().rev() {
                let pair = vm.heap.cons(k, v);
                list = vm.heap.cons(pair, list);
            }
            Ok(list)
        });
        self.def_builtin_in_pkg("RUCL-RUNTIME", "LOOP-PKG-SYMS", |vm, args| {
            let mode = args
                .first()
                .and_then(|v| v.as_symbol_raw())
                .map(|raw| vm.heap.symbols.name(SymbolId(raw)).to_string())
                .unwrap_or_default();
            let pkg_id = match args.get(1).copied() {
                Some(pkg_val) if !pkg_val.is_nil() => vm
                    .resolve_package_id(pkg_val)
                    .ok_or_else(|| vm.make_error("PACKAGE-ERROR", "Package not found", pkg_val))?,
                _ => vm.current_package_id(),
            };
            let syms = match mode.as_str() {
                "EXTERNAL-SYMBOL" | "EXTERNAL-SYMBOLS" => {
                    vm.heap.symbols.package_external_symbols(pkg_id)
                }
                "PRESENT-SYMBOL" | "PRESENT-SYMBOLS" => {
                    vm.heap.symbols.package_present_symbols(pkg_id)
                }
                _ => vm.heap.symbols.package_symbols(pkg_id),
            };
            let mut list = Value::NIL;
            for sym in syms.into_iter().rev() {
                list = vm.heap.cons(Value::from_symbol_raw(sym.0), list);
            }
            Ok(list)
        });
        self.def_builtin("SYMBOLP", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "SYMBOLP requires 1 argument", Value::NIL));
            }
            Ok(if args[0].is_symbol() {
                Value::T
            } else {
                Value::NIL
            })
        });
        self.def_builtin("KEYWORDP", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "KEYWORDP requires 1 argument", Value::NIL));
            }
            Ok(
                if args[0]
                    .as_symbol_raw()
                    .is_some_and(|sr| vm.heap.symbols.is_keyword(SymbolId(sr)))
                {
                    Value::T
                } else {
                    Value::NIL
                },
            )
        });
        self.def_builtin("STREAMP", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "STREAMP requires 1 argument",
                    Value::NIL,
                ));
            }
            Ok(if vm.is_stream_value(args[0]) {
                Value::T
            } else {
                Value::NIL
            })
        });
        fn read_cond_slot(
            vm: &mut Vm,
            args: &[Value],
            fn_name: &str,
            cond_class_name: &str,
            slot_name: &str,
        ) -> Result<Value, ControlSignal> {
            if args.len() != 1 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    &format!("{fn_name} requires 1 argument"),
                    Value::NIL,
                ));
            }
            let c = args[0];
            let cond_ty = vm.heap.symbols.intern_cl(cond_class_name);
            if !vm.check_typep(c, cond_ty)? {
                return Err(vm.make_type_error_with_expected(
                    c,
                    cond_ty,
                    &format!("{fn_name} expects a {cond_class_name}"),
                ));
            }
            if let Some((cid, inst_idx)) = vm.instance_class_and_idx(c)
                && let Some(pkg) = vm.heap.symbols.find_package("COMMON-LISP")
                && let Some(slot_sym) = vm.heap.symbols.find_in(pkg, slot_name)
                && let Some(slot_idx) = vm.classes[cid.0 as usize]
                    .slots
                    .iter()
                    .position(|s| s.0 == slot_sym)
            {
                let val = if let Some(owner_cid) = vm.classes[cid.0 as usize]
                    .slot_class_owner
                    .get(slot_idx)
                    .copied()
                    .flatten()
                {
                    vm.classes[owner_cid.0 as usize]
                        .class_slot_values
                        .get(&slot_sym)
                        .copied()
                        .unwrap_or(Value::UNBOUND)
                } else {
                    vm.heap.instances[inst_idx as usize][slot_idx]
                };
                if val == Value::UNBOUND {
                    return Err(vm.make_unbound_slot_error(
                        c,
                        Value::from_symbol_raw(slot_sym.0),
                    ));
                }
                return Ok(val);
            }
            Ok(Value::NIL)
        }
        self.def_builtin("STREAM-ERROR-STREAM", |vm, args| {
            read_cond_slot(vm, args, "STREAM-ERROR-STREAM", "STREAM-ERROR", "STREAM")
        });
        self.def_builtin("TYPE-ERROR-DATUM", |vm, args| {
            read_cond_slot(vm, args, "TYPE-ERROR-DATUM", "TYPE-ERROR", "DATUM")
        });
        self.def_builtin("TYPE-ERROR-EXPECTED-TYPE", |vm, args| {
            read_cond_slot(
                vm,
                args,
                "TYPE-ERROR-EXPECTED-TYPE",
                "TYPE-ERROR",
                "EXPECTED-TYPE",
            )
        });
        self.def_builtin("CELL-ERROR-NAME", |vm, args| {
            read_cond_slot(vm, args, "CELL-ERROR-NAME", "CELL-ERROR", "NAME")
        });
        self.def_builtin("FILE-ERROR-PATHNAME", |vm, args| {
            read_cond_slot(vm, args, "FILE-ERROR-PATHNAME", "FILE-ERROR", "PATHNAME")
        });
        self.def_builtin("PACKAGE-ERROR-PACKAGE", |vm, args| {
            read_cond_slot(vm, args, "PACKAGE-ERROR-PACKAGE", "PACKAGE-ERROR", "PACKAGE")
        });
        self.def_builtin("ARITHMETIC-ERROR-OPERATION", |vm, args| {
            read_cond_slot(
                vm,
                args,
                "ARITHMETIC-ERROR-OPERATION",
                "ARITHMETIC-ERROR",
                "OPERATION",
            )
        });
        self.def_builtin("ARITHMETIC-ERROR-OPERANDS", |vm, args| {
            read_cond_slot(
                vm,
                args,
                "ARITHMETIC-ERROR-OPERANDS",
                "ARITHMETIC-ERROR",
                "OPERANDS",
            )
        });
        self.def_builtin("SIMPLE-CONDITION-FORMAT-CONTROL", |vm, args| {
            read_cond_slot(
                vm,
                args,
                "SIMPLE-CONDITION-FORMAT-CONTROL",
                "SIMPLE-CONDITION",
                "FORMAT-CONTROL",
            )
        });
        self.def_builtin("SIMPLE-CONDITION-FORMAT-ARGUMENTS", |vm, args| {
            read_cond_slot(
                vm,
                args,
                "SIMPLE-CONDITION-FORMAT-ARGUMENTS",
                "SIMPLE-CONDITION",
                "FORMAT-ARGUMENTS",
            )
        });
        self.def_builtin("UNBOUND-SLOT-INSTANCE", |vm, args| {
            read_cond_slot(vm, args, "UNBOUND-SLOT-INSTANCE", "UNBOUND-SLOT", "INSTANCE")
        });
        self.def_builtin("PRINT-NOT-READABLE-OBJECT", |vm, args| {
            read_cond_slot(
                vm,
                args,
                "PRINT-NOT-READABLE-OBJECT",
                "PRINT-NOT-READABLE",
                "OBJECT",
            )
        });
        self.def_builtin("NUMBERP", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "NUMBERP requires 1 argument", Value::NIL));
            }
            let is_num = matches!(
                args[0].tag(),
                Tag::Fixnum | Tag::SingleFloat | Tag::HeapNumber
            );
            Ok(if is_num { Value::T } else { Value::NIL })
        });
        self.def_builtin("INTEGERP", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "INTEGERP requires 1 argument", Value::NIL));
            }
            Ok(if vm.heap.is_integer(args[0]) {
                Value::T
            } else {
                Value::NIL
            })
        });
        self.def_builtin("RATIONALP", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "RATIONALP requires 1 argument", Value::NIL));
            }
            Ok(if vm.heap.is_rational(args[0]) {
                Value::T
            } else {
                Value::NIL
            })
        });
        self.def_builtin("FLOATP", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "FLOATP requires 1 argument", Value::NIL));
            }
            Ok(
                if args[0].as_f32().is_some() || vm.heap.get_f64(args[0]).is_some() {
                    Value::T
                } else {
                    Value::NIL
                },
            )
        });
        self.def_builtin("REALP", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "REALP requires 1 argument", Value::NIL));
            }
            let is_real = args[0].as_f32().is_some()
                || vm.heap.is_rational(args[0])
                || vm.heap.get_f64(args[0]).is_some();
            Ok(if is_real { Value::T } else { Value::NIL })
        });
        self.def_builtin("COMPLEXP", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "COMPLEXP requires 1 argument", Value::NIL));
            }
            Ok(if vm.heap.get_complex(args[0]).is_some() {
                Value::T
            } else {
                Value::NIL
            })
        });
        self.def_builtin("STRINGP", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "STRINGP requires 1 argument", Value::NIL));
            }
            Ok(if vm.is_real_str(args[0]) {
                Value::T
            } else {
                Value::NIL
            })
        });
        self.def_builtin("SIMPLE-STRING-P", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "SIMPLE-STRING-P requires 1 argument", Value::NIL));
            }
            let v = args[0];
            Ok(
                if vm.is_real_str(v)
                    && vm.heap.vector_fill_pointer(v).is_none()
                    && !vm.heap.vector_adjustable(v)
                {
                    Value::T
                } else {
                    Value::NIL
                },
            )
        });
        self.def_builtin("ARRAYP", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "ARRAYP requires 1 argument", Value::NIL));
            }
            Ok(if vm.is_vector_or_str(args[0]) {
                Value::T
            } else {
                Value::NIL
            })
        });
        self.def_builtin("VECTORP", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "VECTORP requires 1 argument", Value::NIL));
            }
            let v = args[0];
            let is_vec = vm.is_vector_or_str(v)
                && vm.heap.vector_dimensions(v).is_none_or(|d| d.len() == 1);
            Ok(if is_vec { Value::T } else { Value::NIL })
        });
        self.def_builtin("SIMPLE-VECTOR-P", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "SIMPLE-VECTOR-P requires 1 argument",
                    Value::NIL,
                ));
            }
            let v = args[0];
            Ok(
                if v.as_vector().is_some_and(|(sub, _)| sub == 0)
                    && !vm.is_stream_value(v)
                    && !vm.is_readtable_val(v)
                    && vm.heap.hash_table_id(v).is_none()
                    && vm.heap.vector_dimensions(v).is_none_or(|d| d.len() == 1)
                    && vm.heap.vector_fill_pointer(v).is_none()
                    && !vm.heap.vector_adjustable(v)
                {
                    Value::T
                } else {
                    Value::NIL
                },
            )
        });
        self.def_builtin("FUNCTIONP", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "FUNCTIONP requires 1 argument", Value::NIL));
            }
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
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "NUMERATOR requires 1 argument", Value::NIL));
            }
            let (num, _) = vm
                .heap
                .get_rational_big(args[0])
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected a RATIONAL", args[0]))?;
            Ok(vm.heap.alloc_bigint(num))
        });

        self.def_builtin("DENOMINATOR", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "DENOMINATOR requires 1 argument", Value::NIL));
            }
            let (_, den) = vm
                .heap
                .get_rational_big(args[0])
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected a RATIONAL", args[0]))?;
            Ok(vm.heap.alloc_bigint(den))
        });

        self.def_builtin("COMPLEX", |vm, args| {
            if args.is_empty() || args.len() > 2 {
                return Err(vm.make_error("PROGRAM-ERROR", "COMPLEX requires 1 or 2 arguments", Value::NIL));
            }
            let real = args[0];
            let imag = args.get(1).copied().unwrap_or(Value::from_fixnum(0));
            Ok(vm.heap.alloc_complex(real, imag))
        });

        self.def_builtin("REALPART", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "REALPART requires 1 argument", Value::NIL));
            }
            if let Some((r, _)) = vm.heap.get_complex(args[0]) {
                Ok(r)
            } else {
                Ok(args[0])
            }
        });

        self.def_builtin("IMAGPART", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "IMAGPART requires 1 argument", Value::NIL));
            }
            if let Some((_, i)) = vm.heap.get_complex(args[0]) {
                Ok(i)
            } else {
                Ok(Value::from_fixnum(0))
            }
        });

        self.def_builtin("CONJUGATE", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "CONJUGATE requires 1 argument", Value::NIL));
            }
            if let Some((r, i)) = vm.heap.get_complex(args[0]) {
                let neg_i = vm.num_sub(Value::from_fixnum(0), i)?;
                Ok(vm.heap.alloc_complex(r, neg_i))
            } else {
                Ok(args[0])
            }
        });

        self.def_builtin("EXPT", |vm, args| {
            if args.len() != 2 {
                return Err(vm.make_error("PROGRAM-ERROR", "EXPT requires 2 arguments", Value::NIL));
            }
            let base = args[0];
            let power = args[1];
            if let (Some((bn, bd)), Some(p)) =
                (vm.heap.get_rational_big(base), vm.heap.get_bigint(power))
            {
                if p.is_zero() {
                    return Ok(Value::from_fixnum(1));
                }
                if !p.is_negative() {
                    if let Some(exp) = p.to_i64().and_then(|e| u32::try_from(e).ok()) {
                        if bd.is_one() {
                            return Ok(vm.heap.alloc_bigint(bn.pow_u32(exp)));
                        }
                        return vm
                            .heap
                            .alloc_ratio_big(bn.pow_u32(exp), bd.pow_u32(exp))
                            .map_err(|m| vm.make_error("DIVISION-BY-ZERO", &m, power));
                    }
                } else if let Some(exp) = p.abs().to_i64().and_then(|e| u32::try_from(e).ok()) {
                    return vm
                        .heap
                        .alloc_ratio_big(bd.pow_u32(exp), bn.pow_u32(exp))
                        .map_err(|m| vm.make_error("DIVISION-BY-ZERO", &m, power));
                }
            }
            let (br, bi, b_cx, b_dbl) = vm.complex_parts_f64(base)?;
            let (pr, pi, p_cx, p_dbl) = vm.complex_parts_f64(power)?;
            let is_double = b_dbl || p_dbl;
            if b_cx || p_cx || (br < 0.0 && pi == 0.0 && pr.fract() != 0.0) {
                if br == 0.0 && bi == 0.0 {
                    if pr > 0.0 {
                        return Ok(if b_cx || p_cx {
                            vm.alloc_complex_prec(0.0, 0.0, is_double)
                        } else {
                            vm.alloc_float_prec(0.0, is_double)
                        });
                    }
                    if pr == 0.0 && pi == 0.0 {
                        return Ok(if b_cx || p_cx {
                            vm.alloc_complex_prec(1.0, 0.0, is_double)
                        } else {
                            vm.alloc_float_prec(1.0, is_double)
                        });
                    }
                    return Err(vm.make_error("DIVISION-BY-ZERO", "EXPT 0 to non-positive power", base));
                }
                let lr = br.hypot(bi).ln();
                let li = bi.atan2(br);
                let prod_r = pr * lr - pi * li;
                let prod_i = pr * li + pi * lr;
                let mag = prod_r.exp();
                return Ok(vm.alloc_complex_prec(mag * prod_i.cos(), mag * prod_i.sin(), is_double));
            }
            if is_double {
                Ok(vm.heap.alloc_f64(br.powf(pr)))
            } else {
                Ok(Value::from_f32((br as f32).powf(pr as f32)))
            }
        });

        self.def_builtin("SQRT", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "SQRT requires 1 argument", Value::NIL));
            }
            let (re, im, is_cx, is_double) = vm.complex_parts_f64(args[0])?;
            if !is_cx {
                if re >= 0.0 {
                    return Ok(vm.alloc_float_prec(re.sqrt(), is_double));
                }
                return Ok(vm.alloc_complex_prec(0.0, (-re).sqrt(), is_double));
            }
            let rad = re.hypot(im);
            let (out_re, out_im) = if re >= 0.0 {
                let ur = f64::midpoint(rad, re).sqrt();
                let ui = if ur == 0.0 { 0.0 } else { im / (2.0 * ur) };
                (ur, ui)
            } else {
                let ui = f64::midpoint(rad, -re).sqrt().copysign(im);
                let ur = if ui == 0.0 { 0.0 } else { im / (2.0 * ui) };
                (ur, ui)
            };
            Ok(vm.alloc_complex_prec(out_re, out_im, is_double))
        });
        self.def_builtin("SIN", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "SIN requires 1 argument", Value::NIL));
            }
            let (a, b, is_cx, is_double) = vm.complex_parts_f64(args[0])?;
            if !is_cx {
                return Ok(vm.alloc_float_prec(a.sin(), is_double));
            }
            Ok(vm.alloc_complex_prec(a.sin() * b.cosh(), a.cos() * b.sinh(), is_double))
        });
        self.def_builtin("COS", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "COS requires 1 argument", Value::NIL));
            }
            let (a, b, is_cx, is_double) = vm.complex_parts_f64(args[0])?;
            if !is_cx {
                return Ok(vm.alloc_float_prec(a.cos(), is_double));
            }
            Ok(vm.alloc_complex_prec(a.cos() * b.cosh(), -a.sin() * b.sinh(), is_double))
        });
        self.def_builtin("EXP", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "EXP requires 1 argument", Value::NIL));
            }
            let (a, b, is_cx, is_double) = vm.complex_parts_f64(args[0])?;
            if !is_cx {
                return Ok(vm.alloc_float_prec(a.exp(), is_double));
            }
            let ea = a.exp();
            Ok(vm.alloc_complex_prec(ea * b.cos(), ea * b.sin(), is_double))
        });
        self.def_builtin("LOG", |vm, args| {
            if args.is_empty() || args.len() > 2 {
                return Err(vm.make_error("PROGRAM-ERROR", "LOG requires 1 or 2 arguments", Value::NIL));
            }
            let (a, b, is_cx, is_double_a) = vm.complex_parts_f64(args[0])?;
            if a == 0.0 && b == 0.0 && vm.heap.is_rational(args[0]) {
                return Err(vm.make_error("DIVISION-BY-ZERO", "LOG of 0", args[0]));
            }
            let (lr, li, res_cx) = if !is_cx && a > 0.0 {
                (a.ln(), 0.0, false)
            } else if !is_cx && a < 0.0 {
                ((-a).ln(), std::f64::consts::PI, true)
            } else {
                (a.hypot(b).ln(), b.atan2(a), true)
            };
            if let Some(&base) = args.get(1) {
                let (ba, bb, b_cx, is_double_b) = vm.complex_parts_f64(base)?;
                let is_double = is_double_a || is_double_b;
                let (br, bi) = if !b_cx && ba > 0.0 {
                    (ba.ln(), 0.0)
                } else if !b_cx && ba < 0.0 {
                    ((-ba).ln(), std::f64::consts::PI)
                } else {
                    (ba.hypot(bb).ln(), bb.atan2(ba))
                };
                let denom = br * br + bi * bi;
                if denom == 0.0 {
                    return Err(vm.make_error("DIVISION-BY-ZERO", "LOG base 1", base));
                }
                let qr = (lr * br + li * bi) / denom;
                let qi = (li * br - lr * bi) / denom;
                if !res_cx && !b_cx && qi == 0.0 {
                    return Ok(vm.alloc_float_prec(qr, is_double));
                }
                return Ok(vm.alloc_complex_prec(qr, qi, is_double));
            }
            if !res_cx {
                Ok(vm.alloc_float_prec(lr, is_double_a))
            } else {
                Ok(vm.alloc_complex_prec(lr, li, is_double_a))
            }
        });

        self.def_builtin("ABS", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "ABS requires 1 argument", Value::NIL));
            }
            if let Some((re, im)) = vm.heap.get_complex(args[0]) {
                let is_double =
                    vm.heap.get_double_f64(re).is_some() || vm.heap.get_double_f64(im).is_some();
                let r = vm.num_to_f64(re)?.hypot(vm.num_to_f64(im)?);
                return Ok(vm.alloc_float_prec(r, is_double));
            }
            if let Some(n) = vm.heap.get_bigint(args[0]) {
                return Ok(vm.heap.alloc_bigint(n.abs()));
            }
            if let Some((num, den)) = vm.heap.get_ratio_big(args[0]) {
                return vm
                    .heap
                    .alloc_ratio_big(num.abs(), den)
                    .map_err(|m| vm.make_error("ARITHMETIC-ERROR", &m, args[0]));
            }
            if let Some(f) = args[0].as_f32() {
                return Ok(Value::from_f32(f.abs()));
            }
            let f = vm.num_to_f64(args[0])?;
            Ok(vm.heap.alloc_f64(f.abs()))
        });

        self.def_builtin("MIN", |vm, args| {
            let Some(&first) = args.first() else {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "MIN requires at least 1 argument",
                    Value::NIL,
                ));
            };
            let mut best = first;
            for &a in &args[1..] {
                if vm.num_cmp(a, best)? == std::cmp::Ordering::Less {
                    best = a;
                }
            }
            Ok(best)
        });

        self.def_builtin("MAX", |vm, args| {
            let Some(&first) = args.first() else {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "MAX requires at least 1 argument",
                    Value::NIL,
                ));
            };
            let mut best = first;
            for &a in &args[1..] {
                if vm.num_cmp(a, best)? == std::cmp::Ordering::Greater {
                    best = a;
                }
            }
            Ok(best)
        });

        self.def_builtin("GCD", |vm, args| {
            let mut acc = BigInt::zero();
            for &a in args {
                let n = vm
                    .heap
                    .get_bigint(a)
                    .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected INTEGER", a))?;
                acc = acc.gcd(&n);
            }
            Ok(vm.heap.alloc_bigint(acc))
        });

        self.def_builtin("LCM", |vm, args| {
            if args.is_empty() {
                return Ok(Value::from_fixnum(1));
            }
            let mut acc = BigInt::one();
            for &a in args {
                let n = vm
                    .heap
                    .get_bigint(a)
                    .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected INTEGER", a))?;
                if n.is_zero() {
                    return Ok(Value::from_fixnum(0));
                }
                acc = acc.lcm(&n);
            }
            Ok(vm.heap.alloc_bigint(acc))
        });

        fn eval_div_builtin<const MODE: u8>(
            vm: &mut Vm,
            args: &[Value],
        ) -> Result<Value, ControlSignal> {
            if args.is_empty() || args.len() > 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "FLOOR/TRUNCATE/CEILING requires 1 or 2 arguments",
                    Value::NIL,
                ));
            }
            let b = args
                .get(1)
                .copied()
                .unwrap_or_else(|| Value::from_fixnum(1));
            let (qv, rv) = real_div_rem::<MODE>(vm, args[0], b)?;
            vm.multiple_values.clear();
            vm.multiple_values.push(qv);
            vm.multiple_values.push(rv);
            Ok(qv)
        }

        self.def_builtin("FLOOR", eval_div_builtin::<0>);
        self.def_builtin("TRUNCATE", eval_div_builtin::<1>);
        self.def_builtin("CEILING", eval_div_builtin::<2>);

        self.def_builtin("MOD", |vm, args| {
            if args.len() != 2 {
                return Err(vm.make_error("PROGRAM-ERROR", "MOD requires 2 arguments", Value::NIL));
            }
            let (_, rv) = real_div_rem::<0>(vm, args[0], args[1])?;
            Ok(rv)
        });

        self.def_builtin("REM", |vm, args| {
            if args.len() != 2 {
                return Err(vm.make_error("PROGRAM-ERROR", "REM requires 2 arguments", Value::NIL));
            }
            let (_, rv) = real_div_rem::<1>(vm, args[0], args[1])?;
            Ok(rv)
        });

        // Bitwise Integer Operations (`LOGAND`, `LOGIOR`, `LOGXOR`, `LOGNOT`, `ASH`)
        self.def_builtin("LOGAND", |vm, args| {
            let mut acc = BigInt::from_i64(-1);
            for &a in args {
                let n = vm.heap.get_bigint(a).ok_or_else(|| {
                    vm.make_error("TYPE-ERROR", "LOGAND expects INTEGER", a)
                })?;
                acc = acc.bitand(&n);
            }
            Ok(vm.heap.alloc_bigint(acc))
        });
        self.def_builtin("LOGIOR", |vm, args| {
            let mut acc = BigInt::ZERO;
            for &a in args {
                let n = vm.heap.get_bigint(a).ok_or_else(|| {
                    vm.make_error("TYPE-ERROR", "LOGIOR expects INTEGER", a)
                })?;
                acc = acc.bitor(&n);
            }
            Ok(vm.heap.alloc_bigint(acc))
        });
        self.def_builtin("LOGXOR", |vm, args| {
            let mut acc = BigInt::ZERO;
            for &a in args {
                let n = vm.heap.get_bigint(a).ok_or_else(|| {
                    vm.make_error("TYPE-ERROR", "LOGXOR expects INTEGER", a)
                })?;
                acc = acc.bitxor(&n);
            }
            Ok(vm.heap.alloc_bigint(acc))
        });
        self.def_builtin("LOGNOT", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "LOGNOT requires 1 argument", Value::NIL));
            }
            let n = vm
                .heap
                .get_bigint(args[0])
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "LOGNOT expects INTEGER", args[0]))?;
            Ok(vm.heap.alloc_bigint(n.bitnot()))
        });
        self.def_builtin("ASH", |vm, args| {
            if args.len() != 2 {
                return Err(vm.make_error("PROGRAM-ERROR", "ASH requires 2 arguments", Value::NIL));
            }
            let n = vm
                .heap
                .get_bigint(args[0])
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "ASH expects INTEGER", args[0]))?;
            let shift = vm
                .heap
                .get_int(args[1])
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "ASH shift expects INTEGER", args[1]))?;
            let res = if shift >= 0 {
                let bits = u32::try_from(shift).map_err(|_| {
                    vm.make_error("ARITHMETIC-ERROR", "ASH shift count too large", args[1])
                })?;
                n.shl_bits(bits)
            } else {
                let bits = u32::try_from(-shift).unwrap_or(u32::MAX);
                n.shr_bits(bits)
            };
            Ok(vm.heap.alloc_bigint(res))
        });

        self.def_builtin("1+", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "1+ requires 1 argument", Value::NIL));
            }
            vm.num_add(args[0], Value::from_fixnum(1))
        });
        self.def_builtin("1-", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "1- requires 1 argument", Value::NIL));
            }
            vm.num_sub(args[0], Value::from_fixnum(1))
        });

        fn numbers_equal(vm: &mut Vm, a: Value, b: Value) -> Result<bool, ControlSignal> {
            if let (Some((r1, i1)), Some((r2, i2))) =
                (vm.heap.get_complex(a), vm.heap.get_complex(b))
            {
                return Ok(
                    vm.num_partial_cmp(r1, r2)? == Some(std::cmp::Ordering::Equal)
                        && vm.num_partial_cmp(i1, i2)? == Some(std::cmp::Ordering::Equal),
                );
            }
            if vm.heap.get_complex(a).is_some() || vm.heap.get_complex(b).is_some() {
                return Ok(false);
            }
            Ok(vm.num_partial_cmp(a, b)? == Some(std::cmp::Ordering::Equal))
        }

        // Numeric Comparisons (`=`, `/=`, `<`, `<=`, `>`, `>=`) across the entire Numerical Tower!
        self.def_builtin("=", |vm, args| {
            if args.is_empty() {
                return Err(vm.make_error("PROGRAM-ERROR", "= requires at least 1 argument", Value::NIL));
            }
            for w in args.windows(2) {
                if !numbers_equal(vm, w[0], w[1])? {
                    return Ok(Value::NIL);
                }
            }
            Ok(Value::T)
        });
        self.def_builtin("/=", |vm, args| {
            if args.is_empty() {
                return Err(vm.make_error("PROGRAM-ERROR", "/= requires at least 1 argument", Value::NIL));
            }
            for (i, &a) in args.iter().enumerate() {
                for &b in &args[i + 1..] {
                    if numbers_equal(vm, a, b)? {
                        return Ok(Value::NIL);
                    }
                }
            }
            Ok(Value::T)
        });
        self.def_builtin("FLOAT", |vm, args| {
            let Some(&num) = args.first() else {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "FLOAT requires at least 1 argument",
                    Value::NIL,
                ));
            };
            let f = vm.num_to_f64(num)?;
            if let Some(&proto) = args.get(1) {
                if vm.heap.get_double_f64(proto).is_some() {
                    Ok(vm.heap.alloc_f64(f))
                } else {
                    Ok(Value::from_f32(f as f32))
                }
            } else if vm.heap.get_double_f64(num).is_some() {
                Ok(num)
            } else {
                Ok(Value::from_f32(f as f32))
            }
        });
        self.def_builtin("<", |vm, args| {
            if args.is_empty() {
                return Err(vm.make_error("PROGRAM-ERROR", "< requires at least 1 argument", Value::NIL));
            }
            for w in args.windows(2) {
                if vm.num_partial_cmp(w[0], w[1])? != Some(std::cmp::Ordering::Less) {
                    return Ok(Value::NIL);
                }
            }
            Ok(Value::T)
        });
        self.def_builtin("<=", |vm, args| {
            if args.is_empty() {
                return Err(vm.make_error("PROGRAM-ERROR", "<= requires at least 1 argument", Value::NIL));
            }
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
            if args.is_empty() {
                return Err(vm.make_error("PROGRAM-ERROR", "> requires at least 1 argument", Value::NIL));
            }
            for w in args.windows(2) {
                if vm.num_partial_cmp(w[0], w[1])? != Some(std::cmp::Ordering::Greater) {
                    return Ok(Value::NIL);
                }
            }
            Ok(Value::T)
        });
        self.def_builtin(">=", |vm, args| {
            if args.is_empty() {
                return Err(vm.make_error("PROGRAM-ERROR", ">= requires at least 1 argument", Value::NIL));
            }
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
            {
                vm.process_declaration_clause(spec);
            }
            Ok(Value::NIL)
        });
        self.def_builtin("VALUES", |vm, args| {
            vm.multiple_values.clear();
            vm.multiple_values.extend_from_slice(args);
            Ok(args.first().copied().unwrap_or(Value::NIL))
        });
        self.def_builtin("ERROR", |vm, args| {
            vm.dispatch_error_datum(args, Value::NIL)?;
            Ok(Value::NIL)
        });
        self.def_builtin("SIGNAL", |vm, args| {
            let sig = vm.signal_condition_datum(args, Value::NIL);
            let _ = vm.dispatch_condition_signal(sig)?;
            Ok(Value::NIL)
        });
        self.def_builtin("WARN", |vm, args| {
            let sig = if let Some(&first) = args.first()
                && let Some(fmt_str) = vm.heap.get_str(first)
            {
                let (msg, _, _) = vm.format_control(&fmt_str, &args[1..])?;
                vm.make_error("SIMPLE-WARNING", &msg, Value::NIL)
            } else {
                vm.signal_condition_datum(args, Value::NIL)
            };
            let msg = match &sig {
                ControlSignal::Condition(rep) => rep.message.clone(),
                _ => String::new(),
            };
            let muffle_sym = vm
                .heap
                .symbols
                .intern_in(vm.heap.symbols.cl_pkg, "MUFFLE-WARNING");
            let id = vm.next_restart_id;
            vm.next_restart_id += 1;
            let saved_active = vm.active_restarts.len();
            let saved_stack = vm.restart_stack.len();
            vm.active_restarts.push(RestartOption {
                name: "MUFFLE-WARNING".to_string(),
                description: "Silence warning".to_string(),
            });
            vm.restart_stack.push(ActiveRestart {
                id,
                name: Some(muffle_sym),
                report: "Silence warning".to_string(),
                unwinds: true,
                func: Value::NIL,
                test_fn: None,
                associated_conditions: Vec::new(),
            });
            let res = vm.dispatch_condition_signal(sig);
            vm.active_restarts.truncate(saved_active);
            vm.restart_stack.truncate(saved_stack);
            match res {
                Err(ControlSignal::InvokeRestart { restart_id, .. }) if restart_id == id => {
                    return Ok(Value::NIL);
                }
                Err(e) => return Err(e),
                Ok(_) => {}
            }
            {
                use std::fmt::Write;
                let _ = writeln!(vm.stdout_capture, "WARNING: {msg}");
            }
            Ok(Value::NIL)
        });
        self.def_builtin("CERROR", |vm, args| {
            if args.len() < 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "CERROR requires continue-format-control and datum",
                    Value::NIL,
                ));
            }
            let desc = if let Some(ctrl) = vm.heap.get_str(args[0]) {
                vm.format_control(&ctrl, &args[2..])?.0
            } else {
                "Continue execution".to_string()
            };
            let cont_sym = vm
                .heap
                .symbols
                .intern_in(vm.heap.symbols.cl_pkg, "CONTINUE");
            let id = vm.next_restart_id;
            vm.next_restart_id += 1;
            let saved_active = vm.active_restarts.len();
            let saved_stack = vm.restart_stack.len();
            vm.active_restarts.push(RestartOption {
                name: "CONTINUE".to_string(),
                description: desc.clone(),
            });
            vm.restart_stack.push(ActiveRestart {
                id,
                name: Some(cont_sym),
                report: desc,
                unwinds: true,
                func: Value::NIL,
                test_fn: None,
                associated_conditions: Vec::new(),
            });
            let res = vm.dispatch_error_datum(&args[1..], Value::NIL);
            vm.active_restarts.truncate(saved_active);
            vm.restart_stack.truncate(saved_stack);
            match res {
                Err(ControlSignal::InvokeRestart { restart_id, .. }) if restart_id == id => {
                    Ok(Value::NIL)
                }
                Err(e) => Err(e),
                Ok(()) => Ok(Value::NIL),
            }
        });
        self.def_builtin("FIND-RESTART", |vm, args| {
            let Some(&desig) = args.first() else {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "FIND-RESTART requires identifier",
                    Value::NIL,
                ));
            };
            let cond = args.get(1).copied();
            Ok(match vm.find_active_restart(desig, cond) {
                Some(r) => vm.alloc_restart_value(&r),
                None => Value::NIL,
            })
        });
        self.def_builtin("COMPUTE-RESTARTS", |vm, args| {
            let cond = args.first().copied();
            let len = vm.restart_stack.len();
            let mut out = Vec::new();
            for i in (0..len).rev() {
                let r = vm.restart_stack[i].clone();
                if vm.restart_visible(&r, cond) {
                    out.push(vm.alloc_restart_value(&r));
                }
            }
            Ok(vm.heap.list(&out))
        });
        self.def_builtin("RESTART-NAME", |vm, args| {
            let Some((cid, idx)) = args.first().and_then(|v| v.as_instance()) else {
                return Err(vm.make_error("TYPE-ERROR", "Expected a RESTART", Value::NIL));
            };
            if cid != vm.restart_class_id {
                return Err(vm.make_error("TYPE-ERROR", "Expected a RESTART", args[0]));
            }
            Ok(vm.heap.instances[idx as usize]
                .get(1)
                .copied()
                .unwrap_or(Value::NIL))
        });
        self.def_builtin("INVOKE-RESTART", |vm, args| {
            let Some(&desig) = args.first() else {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "INVOKE-RESTART requires restart",
                    Value::NIL,
                ));
            };
            let Some(r) = vm.find_active_restart(desig, None) else {
                return Err(vm.make_error(
                    "CONTROL-ERROR",
                    &format!("Restart {} is not active.", vm.heap.prin1(desig)),
                    desig,
                ));
            };
            vm.invoke_found_restart(&r, &args[1..])
        });
        self.def_builtin("INVOKE-RESTART-INTERACTIVELY", |vm, args| {
            let Some(&desig) = args.first() else {
                return Err(vm.make_error("PROGRAM-ERROR", "Expected restart", Value::NIL));
            };
            let Some(r) = vm.find_active_restart(desig, None) else {
                return Err(vm.make_error("CONTROL-ERROR", "Restart not active", desig));
            };
            vm.invoke_found_restart(&r, &[])
        });
        self.def_builtin("CONTINUE", |vm, args| {
            vm.invoke_named_restart("CONTINUE", &[], args.first().copied(), false)
        });
        self.def_builtin("ABORT", |vm, args| {
            vm.invoke_named_restart("ABORT", &[], args.first().copied(), true)
        });
        self.def_builtin("MUFFLE-WARNING", |vm, args| {
            vm.invoke_named_restart("MUFFLE-WARNING", &[], args.first().copied(), true)
        });
        self.def_builtin("USE-VALUE", |vm, args| {
            let val = args.first().copied().unwrap_or(Value::NIL);
            vm.invoke_named_restart("USE-VALUE", &[val], args.get(1).copied(), false)
        });
        self.def_builtin("STORE-VALUE", |vm, args| {
            let val = args.first().copied().unwrap_or(Value::NIL);
            vm.invoke_named_restart("STORE-VALUE", &[val], args.get(1).copied(), false)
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
            if args[1].tag() == Tag::Function {
                if dest.is_nil() {
                    let s_idx = vm.heap.vectors.len() as u32;
                    vm.heap
                        .vectors
                        .push(SpecializedVector::String(String::new()));
                    vm.string_stream_modes.insert(s_idx, 2);
                    let s_val = Value::from_vector(1, s_idx);
                    let mut call_args = Vec::with_capacity(args.len() - 1);
                    call_args.push(s_val);
                    call_args.extend_from_slice(&args[2..]);
                    vm.call_function_fast(args[1], &call_args)?;
                    let out = match vm.heap.vectors.get_mut(s_idx as usize) {
                        Some(SpecializedVector::String(s)) => std::mem::take(s),
                        _ => String::new(),
                    };
                    return Ok(vm.heap.alloc_owned_str(out));
                }
                let out_stream = if dest == Value::T {
                    vm.heap
                        .symbols
                        .find_in(vm.heap.symbols.cl_pkg, "*STANDARD-OUTPUT*")
                        .map_or(Value::T, |sym| vm.heap.symbols.get(sym).value)
                } else {
                    dest
                };
                let mut call_args = Vec::with_capacity(args.len() - 1);
                call_args.push(out_stream);
                call_args.extend_from_slice(&args[2..]);
                vm.call_function_fast(args[1], &call_args)?;
                return Ok(Value::NIL);
            }
            let Some(fmt_str) = vm.heap.get_str(args[1]) else {
                return Err(vm.make_error(
                    "TYPE-ERROR",
                    "FORMAT control must be a string",
                    args[1],
                ));
            };
            let (out, _, _) = vm.format_control(&fmt_str, &args[2..])?;
            if dest.is_nil() {
                Ok(vm.heap.alloc_owned_str(out))
            } else {
                let target = if dest == Value::T { None } else { Some(dest) };
                vm.write_str_to_stream(target, &out);
                Ok(Value::NIL)
            }
        });

        // Stream & String I/O (`PRINC`, `PRIN1`, `PRINT`, `TERPRI`, `WRITE-STRING`, `WRITE-CHAR`, `WRITE-LINE`, ...)
        fn write_to_stream(vm: &mut Vm, stream_opt: Option<Value>, s: &str) {
            vm.write_str_to_stream(stream_opt, s);
        }
        self.def_builtin("PRINC", |vm, args| {
            if args.is_empty() || args.len() > 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "PRINC requires 1 or 2 arguments",
                    Value::NIL,
                ));
            }
            let val = args[0];
            let s = vm.format_with_print_vars(val, Some(false), Some(false), None, None, None, None);
            write_to_stream(vm, args.get(1).copied(), &s);
            Ok(val)
        });
        self.def_builtin("PRIN1", |vm, args| {
            if args.is_empty() || args.len() > 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "PRIN1 requires 1 or 2 arguments",
                    Value::NIL,
                ));
            }
            let val = args[0];
            let s = vm.format_with_print_vars_checked(
                val,
                Some(true),
                None,
                None,
                None,
                None,
                None,
                PrintLimitOverride::Inherit,
                PrintLimitOverride::Inherit,
                None,
                None,
            )?;
            write_to_stream(vm, args.get(1).copied(), &s);
            Ok(val)
        });
        self.def_builtin("PRINT", |vm, args| {
            if args.is_empty() || args.len() > 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "PRINT requires 1 or 2 arguments",
                    Value::NIL,
                ));
            }
            let val = args[0];
            let formatted = vm.format_with_print_vars_checked(
                val,
                Some(true),
                None,
                None,
                None,
                None,
                None,
                PrintLimitOverride::Inherit,
                PrintLimitOverride::Inherit,
                None,
                None,
            )?;
            let s = format!("\n{formatted} ");
            write_to_stream(vm, args.get(1).copied(), &s);
            Ok(val)
        });
        self.def_builtin("TERPRI", |vm, args| {
            if args.len() > 1 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "TERPRI takes at most 1 argument",
                    Value::NIL,
                ));
            }
            write_to_stream(vm, args.first().copied(), "\n");
            Ok(Value::NIL)
        });
        self.def_builtin("WRITE-CHAR", |vm, args| {
            if args.is_empty() || args.len() > 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "WRITE-CHAR requires 1 or 2 arguments",
                    Value::NIL,
                ));
            }
            let val = args[0];
            let ch = val
                .as_char()
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "WRITE-CHAR expects CHARACTER", val))?;
            let mut buf = [0u8; 4];
            let s = ch.encode_utf8(&mut buf);
            write_to_stream(vm, args.get(1).copied(), s);
            Ok(val)
        });
        fn write_str_common<const NEWLINE: bool>(
            vm: &mut Vm,
            args: &[Value],
        ) -> Result<Value, ControlSignal> {
            if args.is_empty() {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "WRITE-STRING/WRITE-LINE requires at least 1 argument",
                    Value::NIL,
                ));
            }
            let str_val = args[0];
            let raw = vm
                .heap
                .get_str(str_val)
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected STRING", str_val))?;
            let mut stream_opt: Option<Value> = None;
            let mut kw_start = 1usize;
            if args.get(1).is_some() && args[1].as_symbol_raw().is_none() {
                stream_opt = Some(args[1]);
                kw_start = 2;
            } else if let Some(s) = args.get(1).copied()
                && s.as_symbol_raw().is_some_and(|raw_sym| {
                    !matches!(vm.heap.symbols.name(SymbolId(raw_sym)), "START" | "END")
                })
            {
                stream_opt = Some(s);
                kw_start = 2;
            }
            let mut start = 0usize;
            let mut end_opt: Option<usize> = None;
            for pair in args.get(kw_start..).unwrap_or(&[]).chunks(2) {
                if pair.len() == 2 {
                    match vm.designator_str(pair[0]).as_str() {
                        "START" => {
                            start = pair[1].as_fixnum().unwrap_or(0).max(0) as usize;
                        }
                        "END" if !pair[1].is_nil() => {
                            end_opt = pair[1].as_fixnum().map(|n| n.max(0) as usize);
                        }
                        _ => {}
                    }
                }
            }
            let chars: Vec<char> = raw.chars().collect();
            let s_idx = start.min(chars.len());
            let e_idx = end_opt
                .map_or(chars.len(), |e| e.min(chars.len()))
                .max(s_idx);
            let mut piece: String = chars[s_idx..e_idx].iter().collect();
            if NEWLINE {
                piece.push('\n');
            }
            write_to_stream(vm, stream_opt, &piece);
            Ok(str_val)
        }
        self.def_builtin("WRITE-STRING", write_str_common::<false>);
        self.def_builtin("WRITE-LINE", write_str_common::<true>);
        self.def_builtin("PRIN1-TO-STRING", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "PRIN1-TO-STRING requires 1 argument",
                    Value::NIL,
                ));
            }
            let s = vm.format_with_print_vars_checked(
                args[0],
                Some(true),
                None,
                None,
                None,
                None,
                None,
                PrintLimitOverride::Inherit,
                PrintLimitOverride::Inherit,
                None,
                None,
            )?;
            Ok(vm.heap.alloc_str(&s))
        });
        self.def_builtin("PRINC-TO-STRING", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "PRINC-TO-STRING requires 1 argument",
                    Value::NIL,
                ));
            }
            let s = vm.format_with_print_vars(args[0], Some(false), Some(false), None, None, None, None);
            Ok(vm.heap.alloc_str(&s))
        });
        self.def_builtin("WRITE-TO-STRING", |vm, args| {
            if args.is_empty() || !(args.len() - 1).is_multiple_of(2) {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "WRITE-TO-STRING requires an object and keyword pairs",
                    Value::NIL,
                ));
            }
            let kw = vm.parse_write_kwargs(&args[1..]);
            let s = vm.format_with_print_vars_checked(
                args[0],
                kw.escape,
                kw.readably,
                kw.base,
                kw.radix,
                kw.case.as_deref(),
                kw.gensym,
                kw.level,
                kw.length,
                kw.circle,
                kw.array,
            )?;
            Ok(vm.heap.alloc_str(&s))
        });
        self.def_builtin("READ-FROM-STRING", |vm, args| {
            if args.is_empty() {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "READ-FROM-STRING requires at least 1 argument",
                    Value::NIL,
                ));
            }
            let raw_s = vm
                .heap
                .get_str(args[0])
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected a STRING", args[0]))?;
            let eof_error_p = !args.get(1).is_some_and(|v| v.is_nil());
            let eof_value = args.get(2).copied().unwrap_or(Value::NIL);
            let char_count = raw_s.chars().count();
            let mut start = 0usize;
            let mut end = char_count;
            let mut preserve_ws = false;
            if args.len() > 3 {
                for pair in args[3..].as_chunks::<2>().0 {
                    match vm.designator_str(pair[0]).as_str() {
                        "START" => {
                            start = pair[1].as_fixnum().unwrap_or(0).max(0) as usize;
                        }
                        "END" if !pair[1].is_nil() => {
                            end = pair[1].as_fixnum().unwrap_or(char_count as i64).max(0) as usize;
                        }
                        "PRESERVE-WHITESPACE" => preserve_ws = !pair[1].is_nil(),
                        _ => {}
                    }
                }
            }
            let start = start.min(char_count);
            let end = end.clamp(start, char_count);
            let byte_start = raw_s
                .char_indices()
                .nth(start)
                .map_or(raw_s.len(), |(i, _)| i);
            let byte_end = raw_s
                .char_indices()
                .nth(end)
                .map_or(raw_s.len(), |(i, _)| i);
            let slice = &raw_s[byte_start..byte_end];
            match vm.read_one_from_str(slice, preserve_ws)? {
                Some((val, byte_pos)) => {
                    let consumed_chars = slice[..byte_pos.min(slice.len())].chars().count();
                    let next_idx = Value::from_fixnum((start + consumed_chars) as i64);
                    vm.multiple_values = vec![val, next_idx];
                    Ok(val)
                }
                None => {
                    if eof_error_p {
                        Err(vm.make_error(
                            "END-OF-FILE",
                            "End of string in READ-FROM-STRING",
                            args[0],
                        ))
                    } else {
                        let next_idx = Value::from_fixnum(end as i64);
                        vm.multiple_values = vec![eof_value, next_idx];
                        Ok(eof_value)
                    }
                }
            }
        });
        self.def_builtin("READ", |vm, args| vm.eval_stream_read(args, false));
        self.def_builtin("READ-PRESERVING-WHITESPACE", |vm, args| {
            vm.eval_stream_read(args, true)
        });
        fn read_char_builtin(vm: &mut Vm, args: &[Value]) -> Result<Value, ControlSignal> {
            let stream_val = args.first().copied().unwrap_or(Value::NIL);
            let eof_error_p = !args.get(1).is_some_and(|v| v.is_nil());
            let eof_value = args.get(2).copied().unwrap_or(Value::NIL);
            let target = vm.resolve_stream_target(stream_val, false);
            if target.as_instance().is_some() {
                if vm.is_fd_stream(target) {
                    return match vm.fd_stream_read_char(target)? {
                        Some(ch) => Ok(Value::from_char(ch)),
                        None if eof_error_p => {
                            Err(vm.make_error("END-OF-FILE", "End of file in READ-CHAR", stream_val))
                        }
                        None => Ok(eof_value),
                    };
                }
                if vm.is_gray_stream(target) {
                    return match vm.gray_read_char(target)? {
                        Some(ch) => Ok(Value::from_char(ch)),
                        None if eof_error_p => {
                            Err(vm.make_error("END-OF-FILE", "End of file in READ-CHAR", stream_val))
                        }
                        None => Ok(eof_value),
                    };
                }
            }
            if let Some(s_idx) = vm.resolve_input_stream_idx(stream_val)?
                && let SpecializedVector::String(buf) = &mut vm.heap.vectors[s_idx]
                && let Some(ch) = buf.chars().next()
            {
                buf.drain(..ch.len_utf8());
                return Ok(Value::from_char(ch));
            }
            if eof_error_p {
                Err(vm.make_error("END-OF-FILE", "End of file in READ-CHAR", stream_val))
            } else {
                Ok(eof_value)
            }
        }
        self.def_builtin("READ-CHAR", read_char_builtin);
        self.def_builtin("READ-CHAR-NO-HANG", |vm, args| {
            let stream_val = args.first().copied().unwrap_or(Value::NIL);
            let target = vm.resolve_stream_target(stream_val, false);
            if target.as_instance().is_some() && vm.is_gray_stream(target) {
                let eof_error_p = !args.get(1).is_some_and(|v| v.is_nil());
                let eof_value = args.get(2).copied().unwrap_or(Value::NIL);
                return match vm.gray_read_char_no_hang(target)? {
                    Some(ch) => Ok(Value::from_char(ch)),
                    None if eof_error_p => Err(vm.make_error(
                        "END-OF-FILE",
                        "End of file in READ-CHAR-NO-HANG",
                        stream_val,
                    )),
                    None => Ok(eof_value),
                };
            }
            read_char_builtin(vm, args)
        });
        self.def_builtin("PEEK-CHAR", |vm, args| {
            let peek_type = args.first().copied().unwrap_or(Value::NIL);
            let stream_val = args.get(1).copied().unwrap_or(Value::NIL);
            let eof_error_p = !args.get(2).is_some_and(|v| v.is_nil());
            let eof_value = args.get(3).copied().unwrap_or(Value::NIL);
            let target = vm.resolve_stream_target(stream_val, false);
            if target.as_instance().is_some() {
                if vm.is_gray_stream(target) {
                    return match vm.gray_peek_char(target, peek_type)? {
                        Some(ch) => Ok(Value::from_char(ch)),
                        None if eof_error_p => {
                            Err(vm.make_error("END-OF-FILE", "End of file in PEEK-CHAR", stream_val))
                        }
                        None => Ok(eof_value),
                    };
                }
                if vm.is_fd_stream(target) {
                    loop {
                        let Some(ch) = vm.fd_stream_read_char(target)? else {
                            return if eof_error_p {
                                Err(vm.make_error("END-OF-FILE", "End of file in PEEK-CHAR", stream_val))
                            } else {
                                Ok(eof_value)
                            };
                        };
                        let matched = if peek_type.is_nil() {
                            true
                        } else if peek_type == Value::T {
                            !ch.is_whitespace()
                        } else if let Some(tc) = peek_type.as_char() {
                            ch == tc
                        } else {
                            true
                        };
                        if matched {
                            vm.fd_stream_unread_char(target, ch);
                            return Ok(Value::from_char(ch));
                        }
                    }
                }
            }
            if let Some(s_idx) = vm.resolve_input_stream_idx(stream_val)?
                && let SpecializedVector::String(buf) = &mut vm.heap.vectors[s_idx]
            {
                if peek_type == Value::T {
                    while let Some(ch) = buf.chars().next() {
                        if ch.is_whitespace() {
                            buf.drain(..ch.len_utf8());
                        } else {
                            break;
                        }
                    }
                } else if let Some(target) = peek_type.as_char() {
                    while let Some(ch) = buf.chars().next() {
                        if ch != target {
                            buf.drain(..ch.len_utf8());
                        } else {
                            break;
                        }
                    }
                }
                if let Some(ch) = buf.chars().next() {
                    return Ok(Value::from_char(ch));
                }
            }
            if eof_error_p {
                Err(vm.make_error("END-OF-FILE", "End of file in PEEK-CHAR", stream_val))
            } else {
                Ok(eof_value)
            }
        });
        self.def_builtin("UNREAD-CHAR", |vm, args| {
            let ch = args
                .first()
                .and_then(|v| v.as_char())
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected CHARACTER", Value::NIL))?;
            let stream_val = args.get(1).copied().unwrap_or(Value::NIL);
            let target = vm.resolve_stream_target(stream_val, false);
            if target.as_instance().is_some() {
                if vm.is_fd_stream(target) {
                    vm.fd_stream_unread_char(target, ch);
                    return Ok(Value::NIL);
                }
                if vm.is_gray_stream(target) {
                    vm.gray_unread_char(target, ch)?;
                    return Ok(Value::NIL);
                }
            }
            if let Some(s_idx) = vm.resolve_input_stream_idx(stream_val)?
                && let SpecializedVector::String(buf) = &mut vm.heap.vectors[s_idx]
            {
                buf.insert(0, ch);
            }
            Ok(Value::NIL)
        });
        self.def_builtin("LISTEN", |vm, args| {
            let stream_val = args.first().copied().unwrap_or(Value::NIL);
            let target = vm.resolve_stream_target(stream_val, false);
            if target.as_instance().is_some() {
                if let Some(ready) = vm.fd_stream_listen(target) {
                    return Ok(if ready { Value::T } else { Value::NIL });
                }
                if vm.is_gray_stream(target) {
                    return Ok(if vm.gray_listen(target)? { Value::T } else { Value::NIL });
                }
            }
            let has_data = vm
                .resolve_input_stream_idx(stream_val)?
                .and_then(|s_idx| match &vm.heap.vectors[s_idx] {
                    SpecializedVector::String(buf) => Some(!buf.is_empty()),
                    _ => None,
                })
                .unwrap_or(false);
            Ok(if has_data { Value::T } else { Value::NIL })
        });
        self.def_builtin("MAKE-STRING-INPUT-STREAM", |vm, args| {
            if args.is_empty() || args.len() > 3 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "MAKE-STRING-INPUT-STREAM requires 1 to 3 arguments",
                    Value::NIL,
                ));
            }
            let raw_s = vm
                .heap
                .get_str(args[0])
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected STRING", args[0]))?;
            let char_count = raw_s.chars().count();
            let start = args.get(1).and_then(|v| v.as_fixnum()).unwrap_or(0).max(0) as usize;
            let end = args
                .get(2)
                .filter(|v| !v.is_nil())
                .and_then(|v| v.as_fixnum())
                .map_or(char_count, |n| n.max(0) as usize);
            let start = start.min(char_count);
            let end = end.clamp(start, char_count);
            let slice: String = raw_s.chars().skip(start).take(end - start).collect();
            let idx = vm.heap.vectors.len() as u32;
            vm.heap.vectors.push(SpecializedVector::String(slice));
            vm.string_stream_modes.insert(idx, 1);
            Ok(Value::from_vector(1, idx))
        });
        self.def_builtin("MAKE-STRING-OUTPUT-STREAM", |vm, _args| {
            let idx = vm.heap.vectors.len() as u32;
            vm.heap
                .vectors
                .push(SpecializedVector::String(String::new()));
            vm.string_stream_modes.insert(idx, 2);
            Ok(Value::from_vector(1, idx))
        });
        self.def_builtin("GET-OUTPUT-STREAM-STRING", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "GET-OUTPUT-STREAM-STRING requires 1 argument",
                    Value::NIL,
                ));
            }
            let Some((_, idx)) = args.first().and_then(|v| v.as_vector()) else {
                return Err(vm.make_error(
                    "TYPE-ERROR",
                    "Expected string output stream",
                    args.first().copied().unwrap_or(Value::NIL),
                ));
            };
            let content = match vm.heap.vectors.get_mut(idx as usize) {
                Some(SpecializedVector::String(s)) => std::mem::take(s),
                _ => {
                    return Err(vm.make_error(
                        "TYPE-ERROR",
                        "Expected string output stream",
                        args[0],
                    ));
                }
            };
            Ok(vm.heap.alloc_str(&content))
        });
        self.def_builtin("SET-MACRO-CHARACTER", |vm, args| {
            if args.len() < 2 || args.len() > 4 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "SET-MACRO-CHARACTER requires 2 to 4 arguments",
                    Value::NIL,
                ));
            }
            let ch = args[0]
                .as_char()
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected CHARACTER", args[0]))?;
            if args[1].is_nil() {
                vm.reader_macros.remove(&ch);
            } else {
                vm.reader_macros.insert(ch, args[1]);
            }
            Ok(Value::T)
        });
        self.def_builtin("GET-MACRO-CHARACTER", |vm, args| {
            if args.is_empty() || args.len() > 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "GET-MACRO-CHARACTER requires 1 or 2 arguments",
                    Value::NIL,
                ));
            }
            let ch = args[0]
                .as_char()
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected CHARACTER", args[0]))?;
            Ok(vm.reader_macros.get(&ch).copied().unwrap_or(Value::NIL))
        });
        self.def_builtin("MAKE-DISPATCH-MACRO-CHARACTER", |vm, args| {
            if args.is_empty() || args.len() > 3 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "MAKE-DISPATCH-MACRO-CHARACTER requires 1 to 3 arguments",
                    Value::NIL,
                ));
            }
            let _ch = args[0]
                .as_char()
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected CHARACTER", args[0]))?;
            Ok(Value::T)
        });
        self.def_builtin("SET-DISPATCH-MACRO-CHARACTER", |vm, args| {
            if args.len() < 3 || args.len() > 4 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "SET-DISPATCH-MACRO-CHARACTER requires 3 or 4 arguments",
                    Value::NIL,
                ));
            }
            let disp = args[0]
                .as_char()
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected CHARACTER", args[0]))?;
            let sub = args[1]
                .as_char()
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected CHARACTER", args[1]))?;
            let key = (disp, sub.to_ascii_uppercase());
            if args[2].is_nil() {
                vm.dispatch_reader_macros.remove(&key);
            } else {
                vm.dispatch_reader_macros.insert(key, args[2]);
            }
            Ok(Value::T)
        });
        self.def_builtin("GET-DISPATCH-MACRO-CHARACTER", |vm, args| {
            if args.len() < 2 || args.len() > 3 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "GET-DISPATCH-MACRO-CHARACTER requires 2 or 3 arguments",
                    Value::NIL,
                ));
            }
            let disp = args[0]
                .as_char()
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected CHARACTER", args[0]))?;
            let sub = args[1]
                .as_char()
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected CHARACTER", args[1]))?;
            let key = (disp, sub.to_ascii_uppercase());
            Ok(vm
                .dispatch_reader_macros
                .get(&key)
                .copied()
                .unwrap_or(Value::NIL))
        });
        self.def_builtin("COPY-READTABLE", |vm, args| {
            let rt_sym_val = vm.heap.symbols.intern_cl("*READTABLE*");
            let rt_sym = SymbolId(rt_sym_val.as_symbol_raw().unwrap());
            let fallback = vm.heap.symbols.get(rt_sym).value;
            let src = args.first().copied().unwrap_or(fallback);
            if src.is_nil() {
                let rt_tag = vm.heap.symbols.intern(":RUCL-READTABLE");
                let rt_upcase = vm.heap.symbols.intern(":UPCASE");
                return Ok(vm.heap.alloc_vector(vec![rt_tag, rt_upcase, Value::NIL]));
            }
            Ok(src)
        });
        let rt_tag = self.heap.symbols.intern(":RUCL-READTABLE");
        let rt_upcase = self.heap.symbols.intern(":UPCASE");
        let default_rt = self.heap.alloc_vector(vec![rt_tag, rt_upcase, Value::NIL]);
        let rt_sym_val = self.heap.symbols.intern_cl("*READTABLE*");
        let rt_sym = SymbolId(rt_sym_val.as_symbol_raw().unwrap());
        self.heap.symbols.get_mut(rt_sym).is_special = true;
        self.heap.symbols.get_mut(rt_sym).value = default_rt;
        self.def_builtin("READTABLEP", |vm, args| {
            let tag = vm.heap.symbols.intern(":RUCL-READTABLE");
            let is_rt = args.first().copied().unwrap_or(Value::NIL).as_vector().is_some_and(|(kind, idx)| {
                kind == 0
                    && matches!(&vm.heap.vectors[idx as usize], SpecializedVector::General(v) if v.first() == Some(&tag))
            });
            Ok(if is_rt { Value::T } else { Value::NIL })
        });
        self.def_builtin("READTABLE-CASE", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "READTABLE-CASE requires 1 argument",
                    Value::NIL,
                ));
            }
            let rt = args[0];
            if let Some((0, idx)) = rt.as_vector()
                && let SpecializedVector::General(v) = &vm.heap.vectors[idx as usize]
                && v.len() >= 2
            {
                return Ok(v[1]);
            }
            Err(vm.make_error("TYPE-ERROR", "Expected READTABLE", rt))
        });
        self.def_builtin("COPY-READTABLE", |vm, args| {
            let rt_tag = vm.heap.symbols.intern(":RUCL-READTABLE");
            let upcase = vm.heap.symbols.intern(":UPCASE");
            let from_arg = args.first().copied();
            let to_arg = args.get(1).copied().filter(|v| !v.is_nil());
            let copied_elems = match from_arg {
                Some(v) if v.is_nil() => vec![rt_tag, upcase, Value::NIL],
                Some(v) => {
                    if let Some((0, idx)) = v.as_vector()
                        && let SpecializedVector::General(elems) = &vm.heap.vectors[idx as usize]
                    {
                        elems.clone()
                    } else {
                        vec![rt_tag, upcase, Value::NIL]
                    }
                }
                None => {
                    let sym_val = vm.heap.symbols.intern_cl("*READTABLE*");
                    let rt = vm
                        .heap
                        .symbols
                        .get(SymbolId(sym_val.as_symbol_raw().unwrap()))
                        .value;
                    if let Some((0, idx)) = rt.as_vector()
                        && let SpecializedVector::General(elems) = &vm.heap.vectors[idx as usize]
                    {
                        elems.clone()
                    } else {
                        vec![rt_tag, upcase, Value::NIL]
                    }
                }
            };
            if let Some(target) = to_arg
                && let Some((0, idx)) = target.as_vector()
                && let SpecializedVector::General(elems) = &mut vm.heap.vectors[idx as usize]
            {
                *elems = copied_elems;
                return Ok(target);
            }
            Ok(vm.heap.alloc_vector(copied_elems))
        });
        self.def_builtin("SET-SYNTAX-FROM-CHAR", |_, _| Ok(Value::T));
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
            let mut dims_vec: Option<Vec<usize>> = None;
            let total_len = if let Some(n) = dim_arg.as_fixnum() {
                n.max(0) as usize
            } else if dim_arg.is_list() {
                let dims = vm
                    .heap
                    .list_to_vec(dim_arg)
                    .map_err(|m| vm.make_error("TYPE-ERROR", &m, dim_arg))?;
                let parsed: Vec<usize> = dims
                    .iter()
                    .map(|v| v.as_fixnum().unwrap_or(1).max(0) as usize)
                    .collect();
                let prod = parsed.iter().copied().product();
                if parsed.len() != 1 {
                    dims_vec = Some(parsed);
                }
                prod
            } else {
                0
            };
            let mut init_elem: Option<Value> = None;
            let mut init_contents: Option<Value> = None;
            let mut elem_type: Option<String> = None;
            let mut is_bit_elem = false;
            let mut fill_pointer: Option<usize> = None;
            let mut adjustable = false;
            let mut displaced_to: Option<Value> = None;
            let mut displaced_offset: usize = 0;
            if args.is_empty() || !(args.len() - 1).is_multiple_of(2) {
                return Err(vm.make_error("PROGRAM-ERROR", "Invalid arguments to MAKE-ARRAY", Value::NIL));
            }
            for pair in args[1..].as_chunks::<2>().0 {
                match vm.designator_str(pair[0]).as_str() {
                    "INITIAL-ELEMENT" => init_elem = Some(pair[1]),
                    "INITIAL-CONTENTS" => init_contents = Some(pair[1]),
                    "ELEMENT-TYPE" => {
                        if let Some(s) = pair[1].as_symbol_raw() {
                            let ty = vm.heap.symbols.name(SymbolId(s)).to_string();
                            is_bit_elem = ty == "BIT";
                            elem_type = Some(ty);
                        } else if let Ok(parts) = vm.heap.list_to_vec(pair[1])
                            && parts.len() == 2
                            && parts[0].as_symbol_raw().is_some_and(|s| {
                                vm.heap.symbols.name(SymbolId(s)) == "UNSIGNED-BYTE"
                            })
                            && parts[1].as_fixnum() == Some(1)
                        {
                            is_bit_elem = true;
                        }
                    }
                    "FILL-POINTER" => {
                        if pair[1] == Value::T {
                            fill_pointer = Some(total_len);
                        } else if pair[1].is_nil() {
                            fill_pointer = None;
                        } else if let Some(fp) = pair[1].as_fixnum() {
                            fill_pointer = Some(fp.max(0) as usize);
                        }
                    }
                    "ADJUSTABLE" => adjustable = !pair[1].is_nil(),
                    "DISPLACED-TO" => {
                        if !pair[1].is_nil() {
                            displaced_to = Some(pair[1]);
                        }
                    }
                    "DISPLACED-INDEX-OFFSET" => {
                        displaced_offset = pair[1].as_fixnum().unwrap_or(0).max(0) as usize;
                    }
                    _ => {}
                }
            }
            let full_dims: Vec<usize> = dims_vec.clone().unwrap_or_else(|| vec![total_len]);
            if is_bit_elem {
                let bits = if let Some(target) = displaced_to {
                    (0..total_len)
                        .map(|i| {
                            if let Some((_, v_idx)) = target.as_vector()
                                && let SpecializedVector::U8(v) = &vm.heap.vectors[v_idx as usize]
                            {
                                v.get(displaced_offset + i).copied().unwrap_or(0)
                            } else {
                                0
                            }
                        })
                        .collect()
                } else if let Some(contents) = init_contents {
                    let mut flat = Vec::with_capacity(total_len);
                    vm.flatten_initial_contents(&full_dims, contents, &mut flat)?;
                    flat.into_iter()
                        .map(|v| u8::from(v.as_fixnum().unwrap_or(0) != 0))
                        .collect()
                } else {
                    let b = u8::from(init_elem.and_then(Value::as_fixnum).unwrap_or(0) != 0);
                    vec![b; total_len]
                };
                let res = vm.heap.alloc_bit_vector(bits, fill_pointer, adjustable);
                if let Some(target) = displaced_to {
                    vm.heap
                        .set_vector_displacement(res, target, displaced_offset);
                }
                if let Some(dims) = dims_vec {
                    vm.heap.set_vector_dimensions(res, dims);
                }
                return Ok(res);
            }
            if matches!(
                elem_type.as_deref(),
                Some("CHARACTER" | "BASE-CHAR" | "STANDARD-CHAR" | "NIL")
            ) {
                let chars = if let Some(target) = displaced_to {
                    if let Some(s) = vm.heap.get_str(target) {
                        let mut sliced: Vec<char> =
                            s.chars().skip(displaced_offset).take(total_len).collect();
                        sliced.resize(total_len, '\0');
                        sliced
                    } else {
                        vec!['\0'; total_len]
                    }
                } else if let Some(contents) = init_contents {
                    let mut flat = Vec::with_capacity(total_len);
                    vm.flatten_initial_contents(&full_dims, contents, &mut flat)?;
                    flat.into_iter()
                        .map(|v| v.as_char().unwrap_or('\0'))
                        .collect()
                } else {
                    let ch = init_elem.and_then(Value::as_char).unwrap_or('\0');
                    vec![ch; total_len]
                };
                let res = vm
                    .heap
                    .alloc_managed_char_array(chars, fill_pointer, adjustable);
                if let Some(target) = displaced_to {
                    vm.heap
                        .set_vector_displacement(res, target, displaced_offset);
                }
                if let Some(dims) = dims_vec {
                    vm.heap.set_vector_dimensions(res, dims);
                }
                return Ok(res);
            }
            if elem_type.as_deref() == Some("DOUBLE-FLOAT")
                && fill_pointer.is_none()
                && !adjustable
                && displaced_to.is_none()
            {
                let elems = if let Some(contents) = init_contents {
                    let mut flat = Vec::with_capacity(total_len);
                    vm.flatten_initial_contents(&full_dims, contents, &mut flat)?;
                    flat.into_iter()
                        .map(|v| vm.num_to_f64(v).unwrap_or(0.0))
                        .collect()
                } else {
                    let f = init_elem
                        .map_or(0.0, |v| vm.num_to_f64(v).unwrap_or(0.0));
                    vec![f; total_len]
                };
                let res = vm.heap.alloc_f64_vector(elems);
                if let Some(dims) = dims_vec {
                    vm.heap.set_vector_dimensions(res, dims);
                }
                return Ok(res);
            }
            let elems = if let Some(target) = displaced_to {
                (0..total_len)
                    .map(|i| {
                        let abs_idx = displaced_offset + i;
                        if let Some((_, v_idx)) = target.as_vector() {
                            match &vm.heap.vectors[v_idx as usize] {
                                SpecializedVector::General(v) => {
                                    v.get(abs_idx).copied().unwrap_or(Value::NIL)
                                }
                                SpecializedVector::F64(v) => v
                                    .get(abs_idx)
                                    .copied()
                                    .map_or(Value::NIL, |f| vm.heap.alloc_f64(f)),
                                SpecializedVector::I32(v) => v
                                    .get(abs_idx)
                                    .copied()
                                    .map_or(Value::NIL, |n| Value::from_fixnum(i64::from(n))),
                                SpecializedVector::U8(v) => v
                                    .get(abs_idx)
                                    .copied()
                                    .map_or(Value::NIL, |n| Value::from_fixnum(i64::from(n))),
                                SpecializedVector::String(s) => {
                                    s.chars().nth(abs_idx).map_or(Value::NIL, Value::from_char)
                                }
                            }
                        } else {
                            Value::NIL
                        }
                    })
                    .collect()
            } else if let Some(contents) = init_contents {
                let mut flat = Vec::with_capacity(total_len);
                vm.flatten_initial_contents(&full_dims, contents, &mut flat)?;
                flat
            } else {
                vec![init_elem.unwrap_or(Value::NIL); total_len]
            };
            let res = if fill_pointer.is_some() || adjustable || displaced_to.is_some() {
                vm.heap
                    .alloc_managed_general_array(elems, fill_pointer, adjustable)
            } else {
                vm.heap.alloc_vector(elems)
            };
            if let Some(target) = displaced_to {
                vm.heap
                    .set_vector_displacement(res, target, displaced_offset);
            }
            if let Some(dims) = dims_vec {
                vm.heap.set_vector_dimensions(res, dims);
            }
            Ok(res)
        });
        self.def_builtin("ADJUST-ARRAY", |vm, args| {
            if args.len() < 2 || !(args.len() - 2).is_multiple_of(2) {
                return Err(vm.make_error("PROGRAM-ERROR", "Invalid arguments to ADJUST-ARRAY", Value::NIL));
            }
            vm.validate_keyword_args(
                &args[2..],
                &[
                    "ELEMENT-TYPE",
                    "INITIAL-ELEMENT",
                    "INITIAL-CONTENTS",
                    "FILL-POINTER",
                    "DISPLACED-TO",
                    "DISPLACED-INDEX-OFFSET",
                ],
            )?;
            let arr = args[0];
            let dim_arg = args.get(1).copied().unwrap_or(Value::from_fixnum(0));
            let new_len = if let Some(n) = dim_arg.as_fixnum() {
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
            let mut init_elem: Option<Value> = None;
            let mut init_contents: Option<Vec<Value>> = None;
            let mut fill_pointer: Option<usize> = None;
            for pair in args.get(2..).unwrap_or(&[]).chunks(2) {
                if pair.len() == 2 {
                    match vm.designator_str(pair[0]).as_str() {
                        "INITIAL-ELEMENT" => init_elem = Some(pair[1]),
                        "INITIAL-CONTENTS" => {
                            init_contents = Some(vm.sequence_elements(pair[1])?);
                        }
                        "FILL-POINTER" => {
                            if pair[1] == Value::T {
                                fill_pointer = Some(new_len);
                            } else if let Some(fp) = pair[1].as_fixnum() {
                                fill_pointer = Some(fp.max(0) as usize);
                            }
                        }
                        _ => {}
                    }
                }
            }
            vm.heap
                .adjust_array(
                    arr,
                    new_len,
                    init_elem,
                    init_contents.as_deref(),
                    fill_pointer,
                )
                .map_err(|m| vm.make_error("TYPE-ERROR", &m, arr))
        });
        self.def_builtin("ARRAY-ELEMENT-TYPE", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "ARRAY-ELEMENT-TYPE requires 1 argument",
                    Value::NIL,
                ));
            }
            let arr = args[0];
            if arr.as_short_str_bytes().is_some() {
                return Ok(vm.heap.symbols.intern_cl("CHARACTER"));
            }
            if let Some((sub, v_idx)) = arr.as_vector() {
                if sub == 5 {
                    return Ok(vm.heap.symbols.intern_cl("BIT"));
                }
                return Ok(match vm.heap.vectors.get(v_idx as usize) {
                    Some(SpecializedVector::String(_)) => vm.heap.symbols.intern_cl("CHARACTER"),
                    Some(SpecializedVector::U8(_)) => {
                        let ub = vm.heap.symbols.intern_cl("UNSIGNED-BYTE");
                        vm.heap.list(&[ub, Value::from_fixnum(8)])
                    }
                    Some(SpecializedVector::I32(_)) => {
                        let sb = vm.heap.symbols.intern_cl("SIGNED-BYTE");
                        vm.heap.list(&[sb, Value::from_fixnum(32)])
                    }
                    Some(SpecializedVector::F64(_)) => vm.heap.symbols.intern_cl("DOUBLE-FLOAT"),
                    _ => Value::T,
                });
            }
            Err(vm.make_error("TYPE-ERROR", "Expected an array", arr))
        });
        self.def_builtin("UPGRADED-ARRAY-ELEMENT-TYPE", |vm, args| {
            if args.is_empty() || args.len() > 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "UPGRADED-ARRAY-ELEMENT-TYPE requires 1 or 2 arguments",
                    Value::NIL,
                ));
            }
            let ty = args[0];
            if let Some(s) = ty.as_symbol_raw() {
                match vm.heap.symbols.name(SymbolId(s)) {
                    "CHARACTER" | "BASE-CHAR" | "STANDARD-CHAR" => {
                        return Ok(vm.heap.symbols.intern_cl("CHARACTER"));
                    }
                    "BIT" => return Ok(vm.heap.symbols.intern_cl("BIT")),
                    "DOUBLE-FLOAT" | "LONG-FLOAT" => {
                        return Ok(vm.heap.symbols.intern_cl("DOUBLE-FLOAT"));
                    }
                    _ => {}
                }
            }
            Ok(Value::T)
        });
        self.def_builtin("CONSTANTP", |vm, args| {
            if args.is_empty() || args.len() > 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "CONSTANTP requires 1 or 2 arguments",
                    Value::NIL,
                ));
            }
            let form = args[0];
            let is_const = if form.is_nil()
                || form == Value::T
                || form.is_fixnum()
                || form.as_f32().is_some()
                || form.as_heap_number().is_some()
                || form.as_char().is_some()
                || form.as_short_str_bytes().is_some()
                || form.as_vector().is_some()
            {
                true
            } else if let Some(s_raw) = form.as_symbol_raw() {
                let sym = SymbolId(s_raw);
                let entry = vm.heap.symbols.get(sym);
                entry.package == vm.heap.symbols.keyword_pkg || entry.is_constant
            } else if let Some(cid) = form.as_cons() {
                vm.heap
                    .conses
                    .car(cid)
                    .as_symbol_raw()
                    .is_some_and(|s| vm.heap.symbols.name(SymbolId(s)) == "QUOTE")
            } else {
                false
            };
            Ok(if is_const { Value::T } else { Value::NIL })
        });
        self.def_builtin("ENCODE-UNIVERSAL-TIME", |vm, args| {
            if args.len() < 6 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "ENCODE-UNIVERSAL-TIME requires at least 6 arguments",
                    Value::NIL,
                ));
            }
            let get_i = |idx: usize| -> Result<i128, ControlSignal> {
                vm.heap.get_int(args[idx]).ok_or_else(|| {
                    vm.make_error("TYPE-ERROR", "Expected integer time component", args[idx])
                })
            };
            let sec = get_i(0)?;
            let min = get_i(1)?;
            let hour = get_i(2)?;
            let day = get_i(3)?;
            let month = get_i(4)?;
            let mut year = get_i(5)?;
            if (0..=99).contains(&year) {
                year += if year >= 76 { 1900 } else { 2000 };
            }
            let tz_hrs = args.get(6).and_then(|v| vm.heap.get_int(*v)).unwrap_or(0);
            let y = if month <= 2 { year - 1 } else { year };
            let era = y.div_euclid(400);
            let yoe = y.rem_euclid(400);
            let doy = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
            let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
            let days_since_1970 = era * 146_097 + doe - 719_468;
            let days_since_1900 = days_since_1970 + 25_567;
            let total_secs =
                days_since_1900 * 86_400 + hour * 3600 + min * 60 + sec + tz_hrs * 3600;
            Ok(vm.heap.alloc_int(total_secs))
        });
        self.def_builtin("MAKE-CONDITION", |vm, args| {
            if args.is_empty() || !(args.len() - 1).is_multiple_of(2) {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "MAKE-CONDITION requires a type and keyword/value pairs",
                    Value::NIL,
                ));
            }
            let type_val = args[0];
            let cond_base_sym = SymbolId(
                vm.heap
                    .symbols
                    .intern_cl("CONDITION")
                    .as_symbol_raw()
                    .unwrap_or(0),
            );
            let sym = type_val.as_symbol_raw().map(SymbolId).ok_or_else(|| {
                vm.make_type_error_with_expected(
                    type_val,
                    Value::from_symbol_raw(cond_base_sym.0),
                    "Expected condition type symbol",
                )
            })?;
            let cid = vm.class_by_name.get(&sym).copied().ok_or_else(|| {
                vm.make_type_error_with_expected(
                    type_val,
                    Value::from_symbol_raw(cond_base_sym.0),
                    "Unknown condition type",
                )
            })?;
            let cond_cid = vm.class_by_name.get(&cond_base_sym).copied();
            let meta = vm.classes[cid.0 as usize].clone();
            if let Some(cond_cid) = cond_cid
                && !meta.cpl.contains(&cond_cid)
            {
                return Err(vm.make_type_error_with_expected(
                    type_val,
                    Value::from_symbol_raw(cond_base_sym.0),
                    "Type is not a condition type",
                ));
            }
            let slot_vals = vm.eval_class_initargs(&meta, &args[1..])?;
            Ok(vm.heap.alloc_instance(cid, slot_vals))
        });
        self.def_builtin("MAKE-SEQUENCE", |vm, args| {
            if args.len() < 2 || !(args.len() - 2).is_multiple_of(2) {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "MAKE-SEQUENCE requires result-type, size, and optional :INITIAL-ELEMENT",
                    Value::NIL,
                ));
            }
            vm.validate_keyword_args(&args[2..], &["INITIAL-ELEMENT"])?;
            let result_type = args[0];
            let size = args[1]
                .as_fixnum()
                .filter(|&n| n >= 0)
                .ok_or_else(|| {
                    vm.make_error(
                        "TYPE-ERROR",
                        "MAKE-SEQUENCE expects a non-negative integer size",
                        args[1],
                    )
                })? as usize;
            let mut init_elem: Option<Value> = None;
            for pair in args[2..].as_chunks::<2>().0 {
                if vm.designator_str(pair[0]) == "INITIAL-ELEMENT" && init_elem.is_none() {
                    init_elem = Some(pair[1]);
                }
            }
            // Validate explicit length in compound sequence type specifiers like (STRING 5), (VECTOR T 3)
            if let Ok(parts) = vm.heap.list_to_vec(result_type)
                && let Some(h) = parts.first().and_then(|v| v.as_symbol_raw())
            {
                let hname = vm.heap.symbols.name(SymbolId(h));
                let expected_len: Option<usize> = match hname {
                    "STRING" | "SIMPLE-STRING" | "BASE-STRING" | "SIMPLE-BASE-STRING"
                    | "BIT-VECTOR" | "SIMPLE-BIT-VECTOR" | "SIMPLE-VECTOR" => {
                        parts.get(1).and_then(|v| v.as_fixnum()).map(|n| n as usize)
                    }
                    "VECTOR" => parts.get(2).and_then(|v| v.as_fixnum()).map(|n| n as usize),
                    "ARRAY" | "SIMPLE-ARRAY" => parts.get(2).and_then(|v| {
                        if let Some(n) = v.as_fixnum() {
                            if n == 1 { None } else { Some(usize::MAX) }
                        } else if let Ok(dims) = vm.heap.list_to_vec(*v) {
                            if dims.len() != 1 {
                                Some(usize::MAX)
                            } else {
                                dims[0].as_fixnum().map(|n| n as usize)
                            }
                        } else {
                            None
                        }
                    }),
                    _ => None,
                };
                if let Some(elen) = expected_len
                    && elen != size
                {
                    return Err(vm.make_error(
                        "TYPE-ERROR",
                        "MAKE-SEQUENCE size does not match result-type length",
                        result_type,
                    ));
                }
            }
            let (base_ty, elem_ty) = vm.parse_seq_type_spec(result_type);
            match base_ty.as_str() {
                "NULL" => {
                    if size != 0 {
                        return Err(vm.make_error(
                            "TYPE-ERROR",
                            "Cannot make non-empty sequence of type NULL",
                            result_type,
                        ));
                    }
                    Ok(Value::NIL)
                }
                "CONS" => {
                    if size == 0 {
                        return Err(vm.make_error(
                            "TYPE-ERROR",
                            "Cannot make empty sequence of type CONS",
                            result_type,
                        ));
                    }
                    let elems = vec![init_elem.unwrap_or(Value::NIL); size];
                    Ok(vm.heap.list(&elems))
                }
                "LIST" => {
                    let elems = vec![init_elem.unwrap_or(Value::NIL); size];
                    Ok(vm.heap.list(&elems))
                }
                "STRING" | "SIMPLE-STRING" | "BASE-STRING" | "SIMPLE-BASE-STRING" => {
                    let ch = match init_elem {
                        Some(v) => v.as_char().ok_or_else(|| {
                            vm.make_error("TYPE-ERROR", "Expected CHARACTER initial-element", v)
                        })?,
                        None => '\0',
                    };
                    let s: String = std::iter::repeat_n(ch, size).collect();
                    Ok(vm.heap.alloc_mutable_string(s))
                }
                "BIT-VECTOR" | "SIMPLE-BIT-VECTOR" => {
                    let b = u8::from(init_elem.and_then(Value::as_fixnum).unwrap_or(0) != 0);
                    Ok(vm.heap.alloc_bit_vector(vec![b; size], None, false))
                }
                "VECTOR" | "SIMPLE-VECTOR" | "ARRAY" | "SIMPLE-ARRAY" | "SEQUENCE" => {
                    if matches!(
                        elem_ty.as_deref(),
                        Some("CHARACTER" | "BASE-CHAR" | "STANDARD-CHAR")
                    ) {
                        let ch = match init_elem {
                            Some(v) => v.as_char().ok_or_else(|| {
                                vm.make_error("TYPE-ERROR", "Expected CHARACTER initial-element", v)
                            })?,
                            None => '\0',
                        };
                        let s: String = std::iter::repeat_n(ch, size).collect();
                        return Ok(vm.heap.alloc_str(&s));
                    }
                    if elem_ty.as_deref() == Some("BIT") {
                        let b = u8::from(init_elem.and_then(Value::as_fixnum).unwrap_or(0) != 0);
                        return Ok(vm.heap.alloc_bit_vector(vec![b; size], None, false));
                    }
                    let elems = vec![init_elem.unwrap_or(Value::NIL); size];
                    Ok(vm.heap.alloc_vector(elems))
                }
                _ => Err(vm.make_error(
                    "TYPE-ERROR",
                    "Invalid sequence type in MAKE-SEQUENCE",
                    result_type,
                )),
            }
        });
        self.def_builtin("PROBE-FILE", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "PROBE-FILE requires 1 argument",
                    Value::NIL,
                ));
            }
            let p = vm.resolve_pathspec_str(args[0])?;
            if p.contains('*') || p.contains('?') {
                return Err(vm.make_error(
                    "FILE-ERROR",
                    "Wildcard pathnames are not allowed in PROBE-FILE",
                    args[0],
                ));
            }
            let resolved = vm.resolve_default_pathname(std::path::Path::new(&p));
            if resolved.exists() {
                let canon = std::fs::canonicalize(&resolved).unwrap_or(resolved);
                let s = canon.to_string_lossy().into_owned();
                Ok(vm.parse_pathname_str(&s))
            } else {
                Ok(Value::NIL)
            }
        });
        self.def_builtin("LOAD", |vm, args| {
            if args.is_empty() {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "LOAD requires at least 1 argument",
                    Value::NIL,
                ));
            }
            let p = vm.resolve_pathspec_str(args[0])?;
            vm.load_file_with_context(std::path::Path::new(&p), None)?;
            Ok(Value::T)
        });
        self.def_builtin("COMPILE-FILE-PATHNAME", |vm, args| {
            if args.is_empty() || !(args.len() - 1).is_multiple_of(2) {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "COMPILE-FILE-PATHNAME requires input file and keyword pairs",
                    Value::NIL,
                ));
            }
            let p = vm.resolve_pathspec_str(args[0])?;
            let resolved = vm.resolve_default_pathname(std::path::Path::new(&p));
            let mut out = crate::fasl::default_fasl_pathname(&resolved);
            for pair in args.get(1..).unwrap_or(&[]).chunks(2) {
                if pair.len() == 2
                    && let Some(sr) = pair[0].as_symbol_raw()
                    && vm.heap.symbols.name(SymbolId(sr)) == "OUTPUT-FILE"
                    && let Ok(op) = vm.resolve_pathspec_str(pair[1])
                {
                    out = vm.resolve_default_pathname(std::path::Path::new(&op));
                }
            }
            let s = out.to_string_lossy().into_owned();
            Ok(vm.parse_pathname_str(&s))
        });
        self.def_builtin("COMPILE-FILE", |vm, args| {
            if args.is_empty() || !(args.len() - 1).is_multiple_of(2) {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "COMPILE-FILE requires input file and keyword pairs",
                    Value::NIL,
                ));
            }
            let p = vm.resolve_pathspec_str(args[0])?;
            let resolved = vm.resolve_default_pathname(std::path::Path::new(&p));
            let mut out_opt: Option<std::path::PathBuf> = None;
            for pair in args.get(1..).unwrap_or(&[]).chunks(2) {
                if pair.len() == 2
                    && let Some(sr) = pair[0].as_symbol_raw()
                    && vm.heap.symbols.name(SymbolId(sr)) == "OUTPUT-FILE"
                    && let Ok(op) = vm.resolve_pathspec_str(pair[1])
                {
                    out_opt = Some(vm.resolve_default_pathname(std::path::Path::new(&op)));
                }
            }
            let (out_path, warnings_p, failure_p) = crate::fasl::compile_file_to_fasl(
                vm,
                &resolved,
                out_opt.as_deref(),
            )?;
            let out_s = out_path.to_string_lossy().into_owned();
            let out_val = vm.parse_pathname_str(&out_s);
            let w_val = if warnings_p { Value::T } else { Value::NIL };
            let f_val = if failure_p { Value::T } else { Value::NIL };
            vm.multiple_values = vec![out_val, w_val, f_val];
            Ok(out_val)
        });
        self.def_builtin_in_pkg("RUCL", "LAST-COMPILE-WARNINGS", |vm, _args| {
            let items: Vec<Value> = vm
                .compile_warnings
                .clone()
                .into_iter()
                .map(|s| vm.heap.alloc_str(&s))
                .collect();
            Ok(vm.heap.list(&items))
        });
        self.def_builtin_in_pkg("RUCL", "%BEGIN-COMPILATION-UNIT", |vm, _args| {
            if vm.compilation_unit_depth == 0 {
                vm.compile_warnings.clear();
                vm.deferred_undef_syms.clear();
            }
            vm.compilation_unit_depth += 1;
            Ok(Value::NIL)
        });
        self.def_builtin_in_pkg("RUCL", "%END-COMPILATION-UNIT", |vm, _args| {
            if vm.compilation_unit_depth > 0 {
                vm.compilation_unit_depth -= 1;
            }
            if vm.compilation_unit_depth == 0 {
                let deferred = std::mem::take(&mut vm.deferred_undef_syms);
                for sym in deferred {
                    if vm.heap.symbols.get(sym).function != Value::UNBOUND {
                        let msg = format!("Undefined function {}", vm.heap.symbols.name(sym));
                        vm.compile_warnings.retain(|w| w != &msg);
                    }
                }
            }
            Ok(if vm.compile_warnings.is_empty() {
                Value::NIL
            } else {
                Value::T
            })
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
            if args.len() == 2 && vm.heap.vector_dimensions(args[0]).is_none() {
                vm.read_array_elem(args[0], args[1], args[1])
            } else if args.is_empty() {
                Err(vm.make_error("PROGRAM-ERROR", "AREF requires an array", Value::NIL))
            } else {
                let mut subscripts = Vec::with_capacity(args.len().saturating_sub(1));
                for &sv in &args[1..] {
                    let s = sv.as_fixnum().filter(|&n| n >= 0).ok_or_else(|| {
                        vm.make_error("TYPE-ERROR", "Expected non-negative fixnum subscript", sv)
                    })? as usize;
                    subscripts.push(s);
                }
                let flat = vm
                    .heap
                    .compute_row_major_index(args[0], &subscripts)
                    .map_err(|m| vm.make_error("ERROR", &m, args[0]))?;
                let idx_val = Value::from_fixnum(flat as i64);
                vm.read_array_elem(args[0], idx_val, args.get(1).copied().unwrap_or(idx_val))
            }
        });
        self.def_builtin("ARRAY-ROW-MAJOR-INDEX", |vm, args| {
            if args.is_empty() {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "ARRAY-ROW-MAJOR-INDEX requires an array",
                    Value::NIL,
                ));
            }
            let mut subscripts = Vec::with_capacity(args.len().saturating_sub(1));
            for &sv in &args[1..] {
                let s = sv.as_fixnum().filter(|&n| n >= 0).ok_or_else(|| {
                    vm.make_error("TYPE-ERROR", "Expected non-negative fixnum subscript", sv)
                })? as usize;
                subscripts.push(s);
            }
            let flat = vm
                .heap
                .compute_row_major_index(args[0], &subscripts)
                .map_err(|m| vm.make_error("ERROR", &m, args[0]))?;
            Ok(Value::from_fixnum(flat as i64))
        });
        self.def_builtin("ROW-MAJOR-AREF", |vm, args| {
            if args.len() != 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "ROW-MAJOR-AREF requires 2 arguments",
                    Value::NIL,
                ));
            }
            vm.read_array_elem(args[0], args[1], args[1])
        });
        self.def_builtin("SVREF", |vm, args| {
            if args.len() != 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "SVREF requires 2 arguments",
                    Value::NIL,
                ));
            }
            vm.read_array_elem(args[0], args[1], args[1])
        });
        self.def_builtin("ARRAY-DISPLACEMENT", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "ARRAY-DISPLACEMENT requires 1 argument", Value::NIL));
            }
            let _ = vm
                .heap
                .vector_total_size(args[0])
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected an ARRAY", args[0]))?;
            let offset = Value::from_fixnum(0);
            vm.multiple_values = vec![Value::NIL, offset];
            Ok(Value::NIL)
        });
        self.def_builtin("FILL-POINTER", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "FILL-POINTER requires 1 argument", Value::NIL));
            }
            vm.heap
                .vector_fill_pointer(args[0])
                .map(|fp| Value::from_fixnum(fp as i64))
                .ok_or_else(|| {
                    vm.make_error("TYPE-ERROR", "Vector does not have a fill pointer", args[0])
                })
        });
        self.def_builtin("ARRAY-HAS-FILL-POINTER-P", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "ARRAY-HAS-FILL-POINTER-P requires 1 argument", Value::NIL));
            }
            if vm.heap.vector_total_size(args[0]).is_none() {
                return Err(vm.make_error("TYPE-ERROR", "Expected an ARRAY", args[0]));
            }
            Ok(if vm.heap.vector_fill_pointer(args[0]).is_some() {
                Value::T
            } else {
                Value::NIL
            })
        });
        self.def_builtin("ADJUSTABLE-ARRAY-P", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "ADJUSTABLE-ARRAY-P requires 1 argument", Value::NIL));
            }
            if vm.heap.vector_total_size(args[0]).is_none() {
                return Err(vm.make_error("TYPE-ERROR", "Expected an ARRAY", args[0]));
            }
            Ok(if vm.heap.vector_adjustable(args[0]) {
                Value::T
            } else {
                Value::NIL
            })
        });
        self.def_builtin("ARRAY-TOTAL-SIZE", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "ARRAY-TOTAL-SIZE requires 1 argument", Value::NIL));
            }
            vm.heap
                .vector_total_size(args[0])
                .map(|sz| Value::from_fixnum(sz as i64))
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected an ARRAY", args[0]))
        });
        self.def_builtin("ARRAY-DIMENSION", |vm, args| {
            if args.len() != 2 {
                return Err(vm.make_error("PROGRAM-ERROR", "ARRAY-DIMENSION requires 2 arguments", Value::NIL));
            }
            let axis = args[1].as_fixnum().filter(|&n| n >= 0).ok_or_else(|| {
                vm.make_error("TYPE-ERROR", "Axis must be a non-negative integer", args[1])
            })? as usize;
            if let Some(dims) = vm.heap.vector_dimensions(args[0]) {
                return dims.get(axis).map(|&d| Value::from_fixnum(d as i64)).ok_or_else(|| {
                    vm.make_error("TYPE-ERROR", "Axis out of bounds for array rank", args[1])
                });
            }
            if axis != 0 {
                return Err(vm.make_error("TYPE-ERROR", "Invalid axis for 1D array", args[1]));
            }
            vm.heap
                .vector_total_size(args[0])
                .map(|sz| Value::from_fixnum(sz as i64))
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected an ARRAY", args[0]))
        });
        self.def_builtin("ARRAY-DIMENSIONS", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "ARRAY-DIMENSIONS requires 1 argument", Value::NIL));
            }
            if let Some(dims) = vm.heap.vector_dimensions(args[0]) {
                let vals: Vec<Value> = dims.iter().map(|&d| Value::from_fixnum(d as i64)).collect();
                return Ok(vm.heap.list(&vals));
            }
            let sz = vm
                .heap
                .vector_total_size(args[0])
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected an ARRAY", args[0]))?;
            Ok(vm.heap.list(&[Value::from_fixnum(sz as i64)]))
        });
        self.def_builtin("ARRAY-RANK", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "ARRAY-RANK requires 1 argument", Value::NIL));
            }
            if let Some(dims) = vm.heap.vector_dimensions(args[0]) {
                return Ok(Value::from_fixnum(dims.len() as i64));
            }
            if vm.heap.vector_total_size(args[0]).is_some() {
                Ok(Value::from_fixnum(1))
            } else {
                Err(vm.make_error("TYPE-ERROR", "Expected an ARRAY", args[0]))
            }
        });
        self.def_builtin("VECTOR-PUSH", |vm, args| {
            if args.len() != 2 {
                return Err(vm.make_error("PROGRAM-ERROR", "VECTOR-PUSH requires 2 arguments", Value::NIL));
            }
            match vm.heap.vector_push(args[0], args[1], None) {
                Ok(Some(idx)) => Ok(Value::from_fixnum(idx as i64)),
                Ok(None) => Ok(Value::NIL),
                Err(m) => Err(vm.make_error("TYPE-ERROR", &m, args[1])),
            }
        });
        self.def_builtin("VECTOR-PUSH-EXTEND", |vm, args| {
            if args.len() < 2 || args.len() > 3 {
                return Err(vm.make_error("PROGRAM-ERROR", "VECTOR-PUSH-EXTEND requires 2 or 3 arguments", Value::NIL));
            }
            vm.fast_vector_push_extend(args[0], args[1], args.get(2).copied())
        });
        self.def_builtin("VECTOR-POP", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "VECTOR-POP requires 1 argument", Value::NIL));
            }
            vm.heap
                .vector_pop(args[0])
                .map_err(|m| vm.make_error("ERROR", &m, args[0]))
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

        // CLOS & `defstruct` Primitives (`RUCL::%MAKE-INSTANCE`, `SLOT-VALUE`, `RUCL-INSTANCE-OF-P`, `RUCL-SLOT-REF`)
        self.def_builtin_in_pkg("RUCL", "%BUILTIN-MACRO-STUB", |_, args| {
            Ok(args.first().copied().unwrap_or(Value::NIL))
        });
        {
            let sym = self.heap.symbols.intern("RUCL::%BUILTIN-MACRO-STUB");
            if let Some(sr) = sym.as_symbol_raw() {
                self.builtin_macro_stub = self.heap.symbols.get(SymbolId(sr)).function;
            }
        }
        self.def_builtin_in_pkg("RUCL", "%MAKE-INSTANCE", |vm, args| {
            if args.is_empty() || !(args.len() - 1).is_multiple_of(2) {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "MAKE-INSTANCE requires a class and initarg pairs",
                    Value::NIL,
                ));
            }
            let class_id = vm.resolve_class_id(args[0]).ok_or_else(|| {
                if args[0].as_symbol_raw().is_some() {
                    vm.make_error("ERROR", "Unknown class in MAKE-INSTANCE", args[0])
                } else {
                    vm.make_error(
                        "TYPE-ERROR",
                        "MAKE-INSTANCE expects a class or class symbol",
                        args[0],
                    )
                }
            })?;
            let meta = vm.classes[class_id.0 as usize].clone();
            let std_obj_cid = vm
                .heap
                .symbols
                .find_in(vm.heap.symbols.cl_pkg, "STANDARD-OBJECT")
                .and_then(|s| vm.class_by_name.get(&s).copied());
            let is_std_obj = std_obj_cid.is_some_and(|so| meta.cpl.contains(&so));
            let ii_sym = SymbolId(
                vm.heap
                    .symbols
                    .intern_cl("INITIALIZE-INSTANCE")
                    .as_symbol_raw()
                    .unwrap_or(0),
            );
            let si_sym = SymbolId(
                vm.heap
                    .symbols
                    .intern_cl("SHARED-INITIALIZE")
                    .as_symbol_raw()
                    .unwrap_or(0),
            );
            let ii_fn = vm.heap.symbols.get(ii_sym).function;
            let si_fn = vm.heap.symbols.get(si_sym).function;
            let has_custom_init = is_std_obj
                && (matches!(
                    ii_fn.as_function(),
                    Some((3, gf_idx))
                        if vm.generics.get(gf_idx as usize).is_some_and(|gf| gf.methods.len() > 1)
                ) || matches!(
                    si_fn.as_function(),
                    Some((3, gf_idx))
                        if vm.generics.get(gf_idx as usize).is_some_and(|gf| gf.methods.len() > 1)
                ));
            if has_custom_init {
                let inst = vm
                    .heap
                    .alloc_instance(class_id, vec![Value::UNBOUND; meta.slots.len()]);
                let mut init_args = Vec::with_capacity(
                    1 + args[1..].len() + meta.default_initargs.len().saturating_mul(2),
                );
                init_args.push(inst);
                init_args.extend_from_slice(&args[1..]);
                let mut seen_default_keys = Vec::new();
                let mut init_env = LexicalEnv::new();
                for &(dk, d_thunk) in &meta.default_initargs {
                    if seen_default_keys.contains(&dk) {
                        continue;
                    }
                    seen_default_keys.push(dk);
                    let explicitly_given = args[1..]
                        .chunks(2)
                        .any(|pair| pair.first().and_then(|v| v.as_symbol_raw()) == Some(dk.0));
                    if !explicitly_given {
                        let dval = vm.apply_function(d_thunk, &[], &mut init_env)?;
                        init_args.push(Value::from_symbol_raw(dk.0));
                        init_args.push(dval);
                    }
                }
                vm.apply_function(ii_fn, &init_args, &mut init_env)?;
                return Ok(inst);
            }
            let slot_vals = vm.eval_class_initargs(&meta, &args[1..])?;
            Ok(vm.heap.alloc_instance(class_id, slot_vals))
        });

        self.def_builtin("SLOT-VALUE", |vm, args| {
            if args.len() != 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "SLOT-VALUE requires 2 arguments",
                    Value::NIL,
                ));
            }
            let (class_id, inst_idx) = vm
                .instance_class_and_idx(args[0])
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected an INSTANCE", args[0]))?;
            let Some(slot_raw) = args[1].as_symbol_raw() else {
                return Err(vm.make_error(
                    "TYPE-ERROR",
                    "SLOT-VALUE expects a SYMBOL slot name",
                    args[1],
                ));
            };
            let slot_sym = SymbolId(slot_raw);
            let meta = &vm.classes[class_id.0 as usize];
            let slot_idx = meta
                .slots
                .iter()
                .position(|(s, _, _)| *s == slot_sym)
                .ok_or_else(|| vm.make_error("ERROR", "Missing slot on instance", args[1]))?;
            let val = if let Some(owner_cid) =
                meta.slot_class_owner.get(slot_idx).copied().flatten()
            {
                vm.classes[owner_cid.0 as usize]
                    .class_slot_values
                    .get(&slot_sym)
                    .copied()
                    .unwrap_or(Value::UNBOUND)
            } else {
                vm.heap
                    .instances
                    .get(inst_idx as usize)
                    .and_then(|slots| slots.get(slot_idx).copied())
                    .unwrap_or(Value::UNBOUND)
            };
            if val == Value::UNBOUND {
                return Err(vm.make_unbound_slot_error(args[0], args[1]));
            }
            Ok(val)
        });

        self.def_builtin("RUCL-MAKE-STRUCT", |vm, args| {
            let class_id = rucl_core::ClassId(args[0].as_fixnum().unwrap_or(0) as u32);
            Ok(vm.heap.alloc_instance(class_id, args[1..].to_vec()))
        });

        self.def_builtin("COPY-STRUCTURE", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "COPY-STRUCTURE requires 1 argument",
                    Value::NIL,
                ));
            }
            vm.heap
                .copy_instance(args[0])
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected structure instance", args[0]))
        });

        self.def_builtin("RUCL-INSTANCE-OF-P", |vm, args| {
            let expected_cid = rucl_core::ClassId(args[1].as_fixnum().unwrap_or(-1) as u32);
            let matched = vm.instance_class_and_idx(args[0]).is_some_and(|(cid, _)| {
                vm.classes
                    .get(cid.0 as usize)
                    .is_some_and(|meta| meta.cpl.contains(&expected_cid))
            });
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
            if args.len() != 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "SLOT-BOUNDP requires 2 arguments",
                    Value::NIL,
                ));
            }
            let (class_id, inst_idx) = vm
                .instance_class_and_idx(args[0])
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected an INSTANCE", args[0]))?;
            let Some(slot_raw) = args[1].as_symbol_raw() else {
                return Err(vm.make_error(
                    "TYPE-ERROR",
                    "SLOT-BOUNDP expects a SYMBOL slot name",
                    args[1],
                ));
            };
            let slot_sym = SymbolId(slot_raw);
            let meta = &vm.classes[class_id.0 as usize];
            let Some(slot_idx) = meta.slots.iter().position(|(s, _, _)| *s == slot_sym) else {
                return Err(vm.make_error("ERROR", "Missing slot on instance", args[1]));
            };
            let val = if let Some(owner_cid) =
                meta.slot_class_owner.get(slot_idx).copied().flatten()
            {
                vm.classes[owner_cid.0 as usize]
                    .class_slot_values
                    .get(&slot_sym)
                    .copied()
                    .unwrap_or(Value::UNBOUND)
            } else {
                vm.heap
                    .instances
                    .get(inst_idx as usize)
                    .and_then(|slots| slots.get(slot_idx).copied())
                    .unwrap_or(Value::UNBOUND)
            };
            Ok(if val != Value::UNBOUND {
                Value::T
            } else {
                Value::NIL
            })
        });

        self.def_builtin("SLOT-EXISTS-P", |vm, args| {
            if args.len() != 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "SLOT-EXISTS-P requires 2 arguments",
                    Value::NIL,
                ));
            }
            let Some(slot_raw) = args[1].as_symbol_raw() else {
                return Err(vm.make_error(
                    "TYPE-ERROR",
                    "SLOT-EXISTS-P expects a SYMBOL slot name",
                    args[1],
                ));
            };
            let slot_sym = SymbolId(slot_raw);
            let exists = vm.instance_class_and_idx(args[0]).is_some_and(|(class_id, _)| {
                vm.classes
                    .get(class_id.0 as usize)
                    .is_some_and(|meta| meta.slots.iter().any(|(s, _, _)| *s == slot_sym))
            });
            Ok(if exists { Value::T } else { Value::NIL })
        });

        self.def_builtin("SLOT-MAKUNBOUND", |vm, args| {
            if args.len() != 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "SLOT-MAKUNBOUND requires 2 arguments",
                    Value::NIL,
                ));
            }
            let (class_id, _) = vm
                .instance_class_and_idx(args[0])
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected an INSTANCE", args[0]))?;
            let Some(slot_raw) = args[1].as_symbol_raw() else {
                return Err(vm.make_error(
                    "TYPE-ERROR",
                    "SLOT-MAKUNBOUND expects a SYMBOL slot name",
                    args[1],
                ));
            };
            let slot_sym = SymbolId(slot_raw);
            let meta = &vm.classes[class_id.0 as usize];
            let slot_idx = meta
                .slots
                .iter()
                .position(|(s, _, _)| *s == slot_sym)
                .ok_or_else(|| vm.make_error("ERROR", "Missing slot on instance", args[1]))?;
            if let Some(owner_cid) = meta.slot_class_owner.get(slot_idx).copied().flatten() {
                vm.classes[owner_cid.0 as usize]
                    .class_slot_values
                    .remove(&slot_sym);
            } else {
                vm.heap.set_instance_slot(args[0], slot_idx, Value::UNBOUND);
            }
            Ok(args[0])
        });

        self.def_builtin_in_pkg("RUCL", "%SHARED-INITIALIZE", |vm, args| {
            if args.len() < 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "SHARED-INITIALIZE requires at least 2 arguments",
                    Value::NIL,
                ));
            }
            let inst = args[0];
            let slot_names = args[1];
            let kw_args = &args[2..];
            if !kw_args.len().is_multiple_of(2) {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "Odd number of keyword/initarg arguments in SHARED-INITIALIZE",
                    Value::NIL,
                ));
            }
            let (cid, inst_idx) = vm
                .instance_class_and_idx(inst)
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected an INSTANCE", inst))?;
            let target_slots: Option<Vec<SymbolId>> = if slot_names == Value::T {
                None
            } else if slot_names.is_nil() {
                Some(Vec::new())
            } else {
                let list = vm
                    .heap
                    .list_to_vec(slot_names)
                    .map_err(|m| vm.make_error("TYPE-ERROR", &m, slot_names))?;
                let mut syms = Vec::with_capacity(list.len());
                for s in list {
                    let sr = s.as_symbol_raw().ok_or_else(|| {
                        vm.make_error("TYPE-ERROR", "Slot name must be a SYMBOL", s)
                    })?;
                    syms.push(SymbolId(sr));
                }
                Some(syms)
            };
            let meta = vm.classes[cid.0 as usize].clone();
            let mut init_env = LexicalEnv::new();
            for (idx, &(slot_sym, initarg_opt, default_val)) in meta.slots.iter().enumerate() {
                let ias: &[SymbolId] = meta.slot_initargs.get(idx).map_or(&[], Vec::as_slice);
                let mut found = None;
                for pair in kw_args.chunks(2) {
                    if pair.len() == 2
                        && let Some(kr) = pair[0].as_symbol_raw()
                    {
                        let ks = SymbolId(kr);
                        if ias.contains(&ks) || initarg_opt == Some(ks) {
                            found = Some(pair[1]);
                            break;
                        }
                    }
                }
                let owner_opt = meta.slot_class_owner.get(idx).copied().flatten();
                if let Some(v) = found {
                    if let Some(owner_cid) = owner_opt {
                        vm.classes[owner_cid.0 as usize]
                            .class_slot_values
                            .insert(slot_sym, v);
                    } else {
                        vm.heap.set_instance_slot(inst, idx, v);
                    }
                    continue;
                }
                let in_slot_names = match &target_slots {
                    None => true,
                    Some(syms) => syms.contains(&slot_sym),
                };
                if !in_slot_names {
                    continue;
                }
                let cur_val = if let Some(owner_cid) = owner_opt {
                    vm.classes[owner_cid.0 as usize]
                        .class_slot_values
                        .get(&slot_sym)
                        .copied()
                        .unwrap_or(Value::UNBOUND)
                } else {
                    vm.heap
                        .instances
                        .get(inst_idx as usize)
                        .and_then(|s| s.get(idx).copied())
                        .unwrap_or(Value::UNBOUND)
                };
                if cur_val == Value::UNBOUND {
                    let new_val = if let Some(Some(thunk)) = meta.slot_initfuncs.get(idx).copied()
                    {
                        vm.apply_function(thunk, &[], &mut init_env)?
                    } else {
                        default_val
                    };
                    if new_val != Value::UNBOUND {
                        if let Some(owner_cid) = owner_opt {
                            vm.classes[owner_cid.0 as usize]
                                .class_slot_values
                                .insert(slot_sym, new_val);
                        } else {
                            vm.heap.set_instance_slot(inst, idx, new_val);
                        }
                    }
                }
            }
            Ok(inst)
        });

        self.def_builtin_in_pkg("RUCL", "%CHANGE-CLASS", |vm, args| {
            if args.len() != 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "%CHANGE-CLASS requires 2 arguments",
                    Value::NIL,
                ));
            }
            let inst = args[0];
            let new_cls_val = args[1];
            let (old_cid, inst_idx) = vm
                .instance_class_and_idx(inst)
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected an INSTANCE", inst))?;
            let new_cid = vm.resolve_class_id(new_cls_val).ok_or_else(|| {
                if new_cls_val.as_symbol_raw().is_some() {
                    vm.make_error("ERROR", "Unknown class in CHANGE-CLASS", new_cls_val)
                } else {
                    vm.make_error(
                        "TYPE-ERROR",
                        "CHANGE-CLASS expects a class or class symbol",
                        new_cls_val,
                    )
                }
            })?;
            let old_meta = vm.classes[old_cid.0 as usize].clone();
            let new_meta = vm.classes[new_cid.0 as usize].clone();
            let raw_old_slots = vm
                .heap
                .instances
                .get(inst_idx as usize)
                .cloned()
                .unwrap_or_else(|| vec![Value::UNBOUND; old_meta.slots.len()]);
            let mut old_bound_map: HashMap<SymbolId, Value> = HashMap::new();
            let mut prev_slots = vec![Value::UNBOUND; old_meta.slots.len()];
            for (idx, &(slot_sym, _, _)) in old_meta.slots.iter().enumerate() {
                let v = if let Some(owner_cid) =
                    old_meta.slot_class_owner.get(idx).copied().flatten()
                {
                    vm.classes[owner_cid.0 as usize]
                        .class_slot_values
                        .get(&slot_sym)
                        .copied()
                        .unwrap_or(Value::UNBOUND)
                } else {
                    raw_old_slots.get(idx).copied().unwrap_or(Value::UNBOUND)
                };
                prev_slots[idx] = v;
                if v != Value::UNBOUND {
                    old_bound_map.insert(slot_sym, v);
                }
            }
            let previous_copy = vm.heap.alloc_instance(old_cid, prev_slots);
            let mut next_slots = Vec::with_capacity(new_meta.slots.len());
            for (idx, &(slot_sym, _, _)) in new_meta.slots.iter().enumerate() {
                if new_meta
                    .slot_class_owner
                    .get(idx)
                    .copied()
                    .flatten()
                    .is_some()
                {
                    next_slots.push(Value::UNBOUND);
                } else {
                    next_slots.push(old_bound_map.get(&slot_sym).copied().unwrap_or(Value::UNBOUND));
                }
            }
            if let Some((raw_orig_cid, _)) = inst.as_instance()
                && raw_orig_cid == new_cid
            {
                vm.changed_instance_classes.remove(&inst_idx);
            } else {
                vm.changed_instance_classes.insert(inst_idx, new_cid);
            }
            if let Some(slots) = vm.heap.instances.get_mut(inst_idx as usize) {
                *slots = next_slots;
            }
            Ok(previous_copy)
        });

        self.def_builtin_in_pkg("RUCL", "%ADDED-SLOT-NAMES", |vm, args| {
            if args.len() != 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "%ADDED-SLOT-NAMES requires 2 arguments",
                    Value::NIL,
                ));
            }
            let Some((old_cid, _)) = vm.instance_class_and_idx(args[0]) else {
                return Ok(Value::NIL);
            };
            let Some((new_cid, _)) = vm.instance_class_and_idx(args[1]) else {
                return Ok(Value::NIL);
            };
            let old_slots = &vm.classes[old_cid.0 as usize].slots;
            let new_slots = &vm.classes[new_cid.0 as usize].slots;
            let mut added = Vec::new();
            for &(s, _, _) in new_slots {
                if !old_slots.iter().any(|&(os, _, _)| os == s) {
                    added.push(Value::from_symbol_raw(s.0));
                }
            }
            Ok(vm.heap.list(&added))
        });

        self.def_builtin_in_pkg("RUCL", "%ALLOCATE-INSTANCE", |vm, args| {
            if args.is_empty() || !(args.len() - 1).is_multiple_of(2) {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "ALLOCATE-INSTANCE requires a class and initarg pairs",
                    Value::NIL,
                ));
            }
            let class_id = vm.resolve_class_id(args[0]).ok_or_else(|| {
                if args[0].as_symbol_raw().is_some() {
                    vm.make_error("ERROR", "Unknown class in ALLOCATE-INSTANCE", args[0])
                } else {
                    vm.make_error(
                        "TYPE-ERROR",
                        "ALLOCATE-INSTANCE expects a class or class symbol",
                        args[0],
                    )
                }
            })?;
            let n_slots = vm.classes[class_id.0 as usize].slots.len();
            Ok(vm
                .heap
                .alloc_instance(class_id, vec![Value::UNBOUND; n_slots]))
        });

        self.def_builtin("ENSURE-GENERIC-FUNCTION", |vm, args| {
            if args.is_empty() || !(args.len() - 1).is_multiple_of(2) {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "ENSURE-GENERIC-FUNCTION requires function-name and keyword pairs",
                    Value::NIL,
                ));
            }
            let Some(fn_raw) = args[0].as_symbol_raw() else {
                return Err(vm.make_error(
                    "TYPE-ERROR",
                    "ENSURE-GENERIC-FUNCTION expects a symbol function-name",
                    args[0],
                ));
            };
            let sym = SymbolId(fn_raw);
            vm.guard_generic_function_name(sym, args[0])?;
            let gf_idx = vm.ensure_generic_function(sym);
            let gf_val = Value::from_function(3, gf_idx);
            vm.heap.symbols.get_mut(sym).function = gf_val;
            Ok(gf_val)
        });

        self.def_builtin_in_pkg("RUCL", "%COMPUTE-APPLICABLE-METHODS", |vm, args| {
            if args.len() != 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "COMPUTE-APPLICABLE-METHODS requires 2 arguments",
                    Value::NIL,
                ));
            }
            let Some((3, gf_idx)) = args[0].as_function() else {
                return Err(vm.make_error(
                    "TYPE-ERROR",
                    "Expected a GENERIC-FUNCTION",
                    args[0],
                ));
            };
            let call_args = vm
                .heap
                .list_to_vec(args[1])
                .map_err(|m| vm.make_error("TYPE-ERROR", &m, args[1]))?;
            let arg_cids: Vec<Option<rucl_core::ClassId>> = call_args
                .iter()
                .map(|&v| {
                    vm.instance_class_and_idx(v)
                        .map(|(cid, _)| cid)
                        .or_else(|| vm.builtin_class_id(v))
                })
                .collect();
            let methods = vm.generics[gf_idx as usize].methods.clone();
            let mut applicable: Vec<(Vec<usize>, Value)> = Vec::new();
            for m in &methods {
                let req_len = m.specializers.len();
                if call_args.len() < req_len {
                    continue;
                }
                let mut ranks = Vec::with_capacity(req_len);
                let mut matches_all = true;
                for i in 0..req_len {
                    if let Some(eql_val) = m.eql_specializers[i] {
                        if vm.values_eql(call_args[i], eql_val) {
                            ranks.push(0);
                        } else {
                            matches_all = false;
                            break;
                        }
                    } else if let Some(req_cid) = m.specializers[i] {
                        let Some(arg_cid) = arg_cids[i] else {
                            matches_all = false;
                            break;
                        };
                        if let Some(pos) = vm.classes[arg_cid.0 as usize]
                            .cpl
                            .iter()
                            .position(|&c| c == req_cid)
                        {
                            ranks.push(pos + 1);
                        } else {
                            matches_all = false;
                            break;
                        }
                    } else {
                        ranks.push(usize::MAX);
                    }
                }
                if matches_all {
                    applicable.push((ranks, m.closure));
                }
            }
            applicable.sort_by(|(a, _), (b, _)| a.cmp(b));
            let closures: Vec<Value> = applicable.into_iter().map(|(_, c)| c).collect();
            Ok(vm.heap.list(&closures))
        });

        self.def_builtin_in_pkg("RUCL", "%REMOVE-METHOD", |vm, args| {
            if args.len() != 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "REMOVE-METHOD requires 2 arguments",
                    Value::NIL,
                ));
            }
            let Some((3, gf_idx)) = args[0].as_function() else {
                return Err(vm.make_error(
                    "TYPE-ERROR",
                    "Expected a GENERIC-FUNCTION",
                    args[0],
                ));
            };
            if let Some(g) = vm.generics.get_mut(gf_idx as usize) {
                g.methods.retain(|m| m.closure != args[1]);
                g.dispatch_cache.clear();
                g.gf_epoch = g.gf_epoch.wrapping_add(1);
            }
            Ok(args[0])
        });

        self.def_builtin_in_pkg("RUCL", "%ADD-METHOD", |vm, args| {
            if args.len() != 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "ADD-METHOD requires 2 arguments",
                    Value::NIL,
                ));
            }
            if args[0].as_function().is_none_or(|(k, _)| k != 3) {
                return Err(vm.make_error(
                    "TYPE-ERROR",
                    "Expected a GENERIC-FUNCTION",
                    args[0],
                ));
            }
            Ok(args[0])
        });

        self.def_builtin_in_pkg("RUCL", "%METHOD-QUALIFIERS", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "METHOD-QUALIFIERS requires 1 argument",
                    Value::NIL,
                ));
            }
            if let Some((0, v_idx)) = args[0].as_vector()
                && let SpecializedVector::General(vec) = &vm.heap.vectors[v_idx as usize]
                && vec.len() >= 3
                && let Some(tag_raw) = vec[0].as_symbol_raw()
                && vm.heap.symbols.is_keyword(SymbolId(tag_raw))
                && vm.heap.symbols.name(SymbolId(tag_raw)) == "RUCL-METHOD"
            {
                if vec[2].is_nil() {
                    return Ok(Value::NIL);
                }
                let q = vec[2];
                return Ok(vm.heap.list(&[q]));
            }
            for g in &vm.generics {
                if let Some(m) = g.methods.iter().find(|m| m.closure == args[0]) {
                    if let Some(cq) = m.custom_qualifier {
                        let qv = Value::from_symbol_raw(cq.0);
                        return Ok(vm.heap.list(&[qv]));
                    }
                    return Ok(match m.qualifier {
                        MethodQualifier::Primary => Value::NIL,
                        MethodQualifier::Before => {
                            let kw = vm.heap.symbols.intern(":BEFORE");
                            vm.heap.list(&[kw])
                        }
                        MethodQualifier::After => {
                            let kw = vm.heap.symbols.intern(":AFTER");
                            vm.heap.list(&[kw])
                        }
                        MethodQualifier::Around => {
                            let kw = vm.heap.symbols.intern(":AROUND");
                            vm.heap.list(&[kw])
                        }
                    });
                }
            }
            Err(vm.make_error("TYPE-ERROR", "Expected a METHOD", args[0]))
        });

        self.def_builtin("MAKE-LOAD-FORM-SAVING-SLOTS", |vm, args| {
            if args.is_empty() || !(args.len() - 1).is_multiple_of(2) {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "MAKE-LOAD-FORM-SAVING-SLOTS requires object and keyword pairs",
                    Value::NIL,
                ));
            }
            let quote_sym = vm.heap.symbols.intern_cl("QUOTE");
            Ok(vm.heap.list(&[quote_sym, args[0]]))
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
            if args.len() < 2 || args.len() > 3 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "TYPEP requires 2 or 3 arguments",
                    Value::NIL,
                ));
            }
            let matched = vm.check_typep(args[0], args[1])?;
            Ok(if matched { Value::T } else { Value::NIL })
        });
        self.def_builtin("SUBTYPEP", |vm, args| {
            if args.len() < 2 || args.len() > 3 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "SUBTYPEP requires 2 or 3 arguments",
                    Value::NIL,
                ));
            }
            let (sub, valid) = vm.check_subtypep(args[0], args[1])?;
            let v1 = if sub { Value::T } else { Value::NIL };
            let v2 = if valid { Value::T } else { Value::NIL };
            vm.multiple_values = vec![v1, v2];
            Ok(v1)
        });

        // Hash Table Primitives (`MAKE-HASH-TABLE`, `GETHASH`, `REMHASH`, `HASH-TABLE-COUNT`, `HASH-TABLE-TEST`, `HASH-TABLE-SIZE`, `HASH-TABLE-P`)
        self.def_builtin("MAKE-HASH-TABLE", |vm, args| {
            let mut test = rucl_core::HashTest::Eql;
            let mut size = 0usize;
            let mut i = 0;
            while i + 1 < args.len() {
                if let Some(kw) = args[i].as_symbol_raw() {
                    let kw_name = vm.heap.symbols.name(SymbolId(kw));
                    if kw_name.eq_ignore_ascii_case("TEST") {
                        let t_val = args[i + 1];
                        let test_name = if let Some(s) = t_val.as_symbol_raw() {
                            Some(vm.heap.symbols.name(SymbolId(s)))
                        } else if let Some((1, bi)) = t_val.as_function() {
                            vm.builtins.get(bi as usize).map(|(n, _)| *n)
                        } else {
                            None
                        };
                        if let Some(name) = test_name {
                            match name.to_ascii_uppercase().as_str() {
                                "EQ" => test = rucl_core::HashTest::Eq,
                                "EQL" => test = rucl_core::HashTest::Eql,
                                "EQUAL" => test = rucl_core::HashTest::Equal,
                                "EQUALP" => test = rucl_core::HashTest::Equalp,
                                _ => {
                                    return Err(vm.make_error(
                                        "TYPE-ERROR",
                                        "Invalid :TEST for MAKE-HASH-TABLE",
                                        t_val,
                                    ));
                                }
                            }
                        }
                    } else if kw_name.eq_ignore_ascii_case("SIZE")
                        && let Some(n) = args[i + 1].as_fixnum()
                        && n >= 0
                    {
                        size = n as usize;
                    }
                }
                i += 2;
            }
            Ok(vm.heap.alloc_hash_table_with(test, size))
        });
        self.def_builtin("HASH-TABLE-P", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "HASH-TABLE-P requires 1 argument", Value::NIL));
            }
            Ok(if vm.heap.hash_table_id(args[0]).is_some() {
                Value::T
            } else {
                Value::NIL
            })
        });
        self.def_builtin("HASH-TABLE-TEST", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "HASH-TABLE-TEST requires 1 argument", Value::NIL));
            }
            let Some(ht_id) = vm.heap.hash_table_id(args[0]) else {
                return Err(vm.make_error("TYPE-ERROR", "Expected HASH-TABLE", args[0]));
            };
            let name = match vm.heap.hash_tables[ht_id].test {
                rucl_core::HashTest::Eq => "EQ",
                rucl_core::HashTest::Eql => "EQL",
                rucl_core::HashTest::Equal => "EQUAL",
                rucl_core::HashTest::Equalp => "EQUALP",
            };
            Ok(vm.heap.symbols.intern_cl(name))
        });
        self.def_builtin("HASH-TABLE-SIZE", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "HASH-TABLE-SIZE requires 1 argument", Value::NIL));
            }
            let Some(ht_id) = vm.heap.hash_table_id(args[0]) else {
                return Err(vm.make_error("TYPE-ERROR", "Expected HASH-TABLE", args[0]));
            };
            Ok(Value::from_fixnum(
                vm.heap.hash_tables[ht_id].capacity() as i64
            ))
        });
        self.def_builtin("HASH-TABLE-REHASH-SIZE", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "HASH-TABLE-REHASH-SIZE requires 1 argument",
                    Value::NIL,
                ));
            }
            if vm.heap.hash_table_id(args[0]).is_none() {
                return Err(vm.make_error("TYPE-ERROR", "Expected HASH-TABLE", args[0]));
            }
            Ok(Value::from_f32(1.5))
        });
        self.def_builtin("HASH-TABLE-REHASH-THRESHOLD", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "HASH-TABLE-REHASH-THRESHOLD requires 1 argument",
                    Value::NIL,
                ));
            }
            if vm.heap.hash_table_id(args[0]).is_none() {
                return Err(vm.make_error("TYPE-ERROR", "Expected HASH-TABLE", args[0]));
            }
            Ok(Value::from_f32(0.8))
        });
        self.def_builtin("GETHASH", |vm, args| {
            if args.len() < 2 || args.len() > 3 {
                return Err(vm.make_error("PROGRAM-ERROR", "GETHASH requires 2 or 3 arguments", Value::NIL));
            }
            vm.fast_gethash(args[0], args[1], args.get(2).copied().unwrap_or(Value::NIL))
        });
        self.def_builtin("REMHASH", |vm, args| {
            if args.len() != 2 {
                return Err(vm.make_error("PROGRAM-ERROR", "REMHASH requires 2 arguments", Value::NIL));
            }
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
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "HASH-TABLE-COUNT requires 1 argument", Value::NIL));
            }
            let Some(ht_id) = vm.heap.hash_table_id(args[0]) else {
                return Err(vm.make_error("TYPE-ERROR", "Expected HASH-TABLE", args[0]));
            };
            Ok(Value::from_fixnum(vm.heap.hash_tables[ht_id].len() as i64))
        });

        // Sequence & Alist Primitives (`ASSOC`, `MEMBER`, `FIND`, `POSITION`, `COUNT`, `EVERY`, `SOME`, `SORT`)
        self.def_builtin("ASSOC", |vm, args| {
            if args.len() < 2 {
                return Err(vm.make_error("PROGRAM-ERROR", "ASSOC requires at least 2 arguments", Value::NIL));
            }
            let key = args[0];
            if args.len() == 2 {
                return vm.assoc_fast(key, args[1]);
            }
            let mut key_fn: Option<Value> = None;
            let mut test_fn: Option<(Value, bool)> = None;
            for pair in args.get(2..).unwrap_or(&[]).as_chunks::<2>().0 {
                match vm.designator_str(pair[0]).as_str() {
                    "KEY" if !pair[1].is_nil() => key_fn = Some(vm.resolve_callable(pair[1])?),
                    "TEST" if !pair[1].is_nil() => {
                        test_fn = Some((vm.resolve_callable(pair[1])?, false));
                    }
                    "TEST-NOT" if !pair[1].is_nil() => {
                        test_fn = Some((vm.resolve_callable(pair[1])?, true));
                    }
                    _ => {}
                }
            }
            let mut env = LexicalEnv::new();
            let mut cur = args[1];
            while let Some(cid) = cur.as_cons() {
                let entry = vm.heap.conses.car(cid);
                if !entry.is_nil() {
                    let Some(ecid) = entry.as_cons() else {
                        return Err(vm.make_error(
                            "TYPE-ERROR",
                            "Expected CONS or NIL in alist",
                            entry,
                        ));
                    };
                    let raw_car = vm.heap.conses.car(ecid);
                    let target = if let Some(kf) = key_fn {
                        vm.apply_function(kf, &[raw_car], &mut env)?
                    } else {
                        raw_car
                    };
                    let matched = if let Some((tf, inv)) = test_fn {
                        let r = vm.apply_function(tf, &[key, target], &mut env)?.is_truthy();
                        if inv { !r } else { r }
                    } else {
                        vm.values_eql(key, target)
                    };
                    if matched {
                        return Ok(entry);
                    }
                }
                cur = vm.heap.conses.cdr(cid);
            }
            if !cur.is_nil() {
                return Err(vm.make_error("TYPE-ERROR", "Expected proper list in ASSOC", cur));
            }
            Ok(Value::NIL)
        });
        self.def_builtin("MEMBER", |vm, args| {
            if args.len() < 2 || !(args.len() - 2).is_multiple_of(2) {
                return Err(vm.make_error("PROGRAM-ERROR", "MEMBER requires item, list, and keyword pairs", Value::NIL));
            }
            vm.validate_keyword_args(&args[2..], &["KEY", "TEST", "TEST-NOT"])?;
            let item = args[0];
            if !args[1].is_list() {
                return Err(vm.make_error("TYPE-ERROR", "MEMBER expects a LIST", args[1]));
            }
            let mut key_seen = false;
            let mut key_fn: Option<Value> = None;
            let mut test_fn: Option<(Value, bool)> = None;
            for pair in args.get(2..).unwrap_or(&[]).as_chunks::<2>().0 {
                match vm.designator_str(pair[0]).as_str() {
                    "KEY" if !key_seen => {
                        key_seen = true;
                        if !pair[1].is_nil() {
                            key_fn = Some(vm.resolve_callable(pair[1])?);
                        }
                    }
                    "TEST" if test_fn.is_none() => {
                        if !pair[1].is_nil() {
                            test_fn = Some((vm.resolve_callable(pair[1])?, false));
                        }
                    }
                    "TEST-NOT" if test_fn.is_none() => {
                        if !pair[1].is_nil() {
                            test_fn = Some((vm.resolve_callable(pair[1])?, true));
                        }
                    }
                    _ => {}
                }
            }
            let mut env = LexicalEnv::new();
            let mut cur = args[1];
            while let Some(cid) = cur.as_cons() {
                let raw_el = vm.heap.conses.car(cid);
                let target = if let Some(kf) = key_fn {
                    vm.apply_function(kf, &[raw_el], &mut env)?
                } else {
                    raw_el
                };
                let matched = if let Some((tf, inv)) = test_fn {
                    let r = vm
                        .apply_function(tf, &[item, target], &mut env)?
                        .is_truthy();
                    if inv { !r } else { r }
                } else {
                    vm.values_eql(item, target)
                };
                if matched {
                    return Ok(cur);
                }
                cur = vm.heap.conses.cdr(cid);
            }
            Ok(Value::NIL)
        });
        self.def_builtin("FIND", |vm, args| {
            vm.eval_seq_search_common::<false, false, false>(args, false)
        });
        self.def_builtin("POSITION", |vm, args| {
            if args.len() == 2 {
                return vm.fast_position2(args[0], args[1]);
            }
            vm.eval_seq_search_common::<true, false, false>(args, false)
        });
        self.def_builtin("COUNT", |vm, args| {
            vm.eval_seq_search_common::<false, true, false>(args, false)
        });
        fn eval_quantifier<const STOP_ON_TRUTHY: bool, const INVERT: bool>(
            vm: &mut Vm,
            args: &[Value],
        ) -> Result<Value, ControlSignal> {
            if args.len() < 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "Expected predicate and at least one sequence",
                    Value::NIL,
                ));
            }
            let pred = vm.resolve_callable(args[0])?;
            if args.len() == 2 && (args[1].is_cons() || args[1].is_nil()) {
                let mut cur = args[1];
                while let Some(cid) = cur.as_cons() {
                    let elem = vm.heap.conses.car(cid);
                    let next = vm.heap.conses.cdr(cid);
                    let res = vm.call_function_fast(pred, &[elem])?;
                    if STOP_ON_TRUTHY && res.is_truthy() {
                        return Ok(if INVERT { Value::NIL } else { res });
                    }
                    if !STOP_ON_TRUTHY && res.is_nil() {
                        return Ok(if INVERT { Value::T } else { Value::NIL });
                    }
                    cur = next;
                }
                if !cur.is_nil() {
                    return Err(vm.make_error("TYPE-ERROR", "Proper list expected", args[1]));
                }
                return Ok(match (STOP_ON_TRUTHY, INVERT) {
                    (false, false) | (true, true) => Value::T,
                    (false, true) | (true, false) => Value::NIL,
                });
            }
            let seqs = args[1..]
                .iter()
                .map(|&s| vm.sequence_elements(s))
                .collect::<Result<Vec<_>, _>>()?;
            let min_len = seqs.iter().map(Vec::len).min().unwrap_or(0);
            let mut call_args = Vec::with_capacity(seqs.len());
            for i in 0..min_len {
                call_args.clear();
                for seq in &seqs {
                    call_args.push(seq[i]);
                }
                let res = vm.call_function_fast(pred, &call_args)?;
                if STOP_ON_TRUTHY && res.is_truthy() {
                    return Ok(if INVERT { Value::NIL } else { res });
                }
                if !STOP_ON_TRUTHY && res.is_nil() {
                    return Ok(if INVERT { Value::T } else { Value::NIL });
                }
            }
            Ok(match (STOP_ON_TRUTHY, INVERT) {
                (false, false) | (true, true) => Value::T,
                (false, true) | (true, false) => Value::NIL,
            })
        }
        self.def_builtin("EVERY", eval_quantifier::<false, false>);
        self.def_builtin("SOME", eval_quantifier::<true, false>);
        self.def_builtin("NOTEVERY", eval_quantifier::<false, true>);
        self.def_builtin("NOTANY", eval_quantifier::<true, true>);
        self.def_builtin("MAP", |vm, args| {
            if args.len() < 3 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "MAP requires result-type, function, and at least one sequence",
                    Value::NIL,
                ));
            }
            let result_type = args[0];
            let fn_val = vm.resolve_callable(args[1])?;
            let seqs = args[2..]
                .iter()
                .map(|&s| vm.sequence_elements(s))
                .collect::<Result<Vec<_>, _>>()?;
            let min_len = seqs.iter().map(Vec::len).min().unwrap_or(0);
            let mut call_args = Vec::with_capacity(seqs.len());
            let mut out = if result_type.is_nil() {
                Vec::new()
            } else {
                Vec::with_capacity(min_len)
            };
            for i in 0..min_len {
                call_args.clear();
                for seq in &seqs {
                    call_args.push(seq[i]);
                }
                let res = vm.call_function_fast(fn_val, &call_args)?;
                if !result_type.is_nil() {
                    out.push(res);
                }
            }
            if result_type.is_nil() {
                return Ok(Value::NIL);
            }
            let (base_ty, elem_ty) = vm.parse_seq_type_spec(result_type);
            match base_ty.as_str() {
                "LIST" | "CONS" | "NULL" => Ok(vm.heap.list(&out)),
                "STRING" | "SIMPLE-STRING" | "BASE-STRING" | "SIMPLE-BASE-STRING" => {
                    let s: String = out
                        .iter()
                        .map(|v| {
                            v.as_char().ok_or_else(|| {
                                vm.make_error("TYPE-ERROR", "Expected CHARACTER result in MAP", *v)
                            })
                        })
                        .collect::<Result<String, _>>()?;
                    Ok(vm.heap.alloc_str(&s))
                }
                "BIT-VECTOR" | "SIMPLE-BIT-VECTOR" => {
                    let bits: Vec<u8> = out
                        .iter()
                        .map(|v| u8::from(v.as_fixnum().unwrap_or(0) != 0))
                        .collect();
                    Ok(vm.heap.alloc_bit_vector(bits, None, false))
                }
                "VECTOR" | "SIMPLE-VECTOR" | "ARRAY" | "SIMPLE-ARRAY" | "SEQUENCE" => {
                    if matches!(
                        elem_ty.as_deref(),
                        Some("CHARACTER" | "BASE-CHAR" | "STANDARD-CHAR")
                    ) {
                        let s: String = out
                            .iter()
                            .map(|v| {
                                v.as_char().ok_or_else(|| {
                                    vm.make_error(
                                        "TYPE-ERROR",
                                        "Expected CHARACTER result in MAP",
                                        *v,
                                    )
                                })
                            })
                            .collect::<Result<String, _>>()?;
                        return Ok(vm.heap.alloc_str(&s));
                    }
                    if elem_ty.as_deref() == Some("BIT") {
                        let bits: Vec<u8> = out
                            .iter()
                            .map(|v| u8::from(v.as_fixnum().unwrap_or(0) != 0))
                            .collect();
                        return Ok(vm.heap.alloc_bit_vector(bits, None, false));
                    }
                    Ok(vm.heap.alloc_vector(out))
                }
                _ => Err(vm.make_error("TYPE-ERROR", "Invalid result-type in MAP", result_type)),
            }
        });
        fn eval_sort_seq(vm: &mut Vm, args: &[Value]) -> Result<Value, ControlSignal> {
            if args.len() < 2 || !(args.len() - 2).is_multiple_of(2) {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "SORT/STABLE-SORT requires sequence, predicate, and optional :KEY",
                    Value::NIL,
                ));
            }
            let seq = args[0];
            let pred = vm.resolve_callable(args[1])?;
            let mut key_fn: Option<Value> = None;
            for pair in args.get(2..).unwrap_or(&[]).as_chunks::<2>().0 {
                if vm.designator_str(pair[0]) == "KEY" && !pair[1].is_nil() {
                    key_fn = Some(vm.resolve_callable(pair[1])?);
                }
            }
            let mut items = vm.sequence_elements(seq)?;
            let mut env = LexicalEnv::new();
            for i in 1..items.len() {
                let mut j = i;
                while j > 0 {
                    let a = if let Some(kf) = key_fn {
                        vm.apply_function(kf, &[items[j]], &mut env)?
                    } else {
                        items[j]
                    };
                    let b = if let Some(kf) = key_fn {
                        vm.apply_function(kf, &[items[j - 1]], &mut env)?
                    } else {
                        items[j - 1]
                    };
                    let cmp = vm.apply_function(pred, &[a, b], &mut env)?;
                    if cmp.is_truthy() {
                        items.swap(j, j - 1);
                        j -= 1;
                    } else {
                        break;
                    }
                }
            }
            if seq.is_list() {
                Ok(vm.heap.list(&items))
            } else if vm.heap.get_str(seq).is_some() {
                let s: String = items.into_iter().filter_map(Value::as_char).collect();
                Ok(vm.heap.alloc_mutable_string(s))
            } else {
                if let Some((0, v_idx)) = seq.as_vector()
                    && let SpecializedVector::General(vec) = &mut vm.heap.vectors[v_idx as usize]
                {
                    for (slot, val) in vec.iter_mut().zip(items.iter().copied()) {
                        *slot = val;
                    }
                    return Ok(seq);
                }
                Ok(vm.heap.alloc_vector(items))
            }
        }
        self.def_builtin("SORT", eval_sort_seq);
        self.def_builtin("STABLE-SORT", eval_sort_seq);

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
        let cadr_fn: BuiltinFn = |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "CADR/SECOND requires 1 argument", Value::NIL));
            }
            nth_cdr_car(vm, args[0], 1)
        };
        let caddr_fn: BuiltinFn = |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "CADDR/THIRD requires 1 argument", Value::NIL));
            }
            nth_cdr_car(vm, args[0], 2)
        };
        self.def_builtin("CADR", cadr_fn);
        self.def_builtin("SECOND", cadr_fn);
        self.def_builtin("CDDR", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "CDDR requires 1 argument", Value::NIL));
            }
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
        self.def_builtin("IDENTITY", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "IDENTITY requires 1 argument", Value::NIL));
            }
            Ok(args[0])
        });
        self.def_builtin("ZEROP", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "ZEROP requires 1 argument", Value::NIL));
            }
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
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "PLUSP requires 1 argument", Value::NIL));
            }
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
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "MINUSP requires 1 argument", Value::NIL));
            }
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
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "EVENP requires 1 argument", Value::NIL));
            }
            let v = args[0];
            if let Some(n) = v.as_fixnum() {
                return Ok(if (n & 1) == 0 { Value::T } else { Value::NIL });
            }
            if let Some(big) = vm.heap.get_bigint(v) {
                return Ok(if big.is_even() { Value::T } else { Value::NIL });
            }
            Err(vm.make_error("TYPE-ERROR", "EVENP requires an integer", v))
        });
        self.def_builtin("ODDP", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "ODDP requires 1 argument", Value::NIL));
            }
            let v = args[0];
            if let Some(n) = v.as_fixnum() {
                return Ok(if (n & 1) != 0 { Value::T } else { Value::NIL });
            }
            if let Some(big) = vm.heap.get_bigint(v) {
                return Ok(if big.is_odd() { Value::T } else { Value::NIL });
            }
            Err(vm.make_error("TYPE-ERROR", "ODDP requires an integer", v))
        });

        fn eval_map_lists<const COLLECT: bool>(
            vm: &mut Vm,
            args: &[Value],
        ) -> Result<Value, ControlSignal> {
            if args.len() < 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "MAPCAR/MAPC requires function and at least 1 list",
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
                    let res = vm.apply_function(fn_val, &[item], &mut env)?;
                    if COLLECT {
                        out.push(res);
                    }
                    cur = next;
                }
                if !cur.is_nil() {
                    return Err(vm.make_error("TYPE-ERROR", "Expected proper list", args[1]));
                }
                return Ok(if COLLECT { vm.heap.list(&out) } else { args[1] });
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
                let res = vm.apply_function(fn_val, &row, &mut env)?;
                if COLLECT {
                    out.push(res);
                }
            }
            Ok(if COLLECT { vm.heap.list(&out) } else { args[1] })
        }
        self.def_builtin("MAPCAR", eval_map_lists::<true>);
        self.def_builtin("MAPC", eval_map_lists::<false>);

        self.def_builtin("REMOVE", |vm, args| {
            vm.eval_seq_remove_common(args, false, false)
        });
        self.def_builtin("DELETE", |vm, args| {
            vm.eval_seq_remove_common(args, false, false)
        });
        self.def_builtin("REMOVE-IF", |vm, args| {
            vm.eval_seq_remove_common(args, true, false)
        });
        self.def_builtin("DELETE-IF", |vm, args| {
            vm.eval_seq_remove_common(args, true, false)
        });
        self.def_builtin("REMOVE-IF-NOT", |vm, args| {
            vm.eval_seq_remove_common(args, true, true)
        });
        self.def_builtin("DELETE-IF-NOT", |vm, args| {
            vm.eval_seq_remove_common(args, true, true)
        });

        self.def_builtin("REDUCE", |vm, args| {
            if args.len() < 2 || !(args.len() - 2).is_multiple_of(2) {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "REDUCE requires (function sequence &key ...)",
                    Value::NIL,
                ));
            }
            vm.validate_keyword_args(&args[2..], &["INITIAL-VALUE", "FROM-END", "START", "END", "KEY"])?;
            let fn_val = vm.resolve_callable(args[0])?;
            let seq = args[1];
            let mut initial_value: Option<Value> = None;
            let mut from_end_opt: Option<bool> = None;
            let mut start_opt: Option<usize> = None;
            let mut end_seen = false;
            let mut end_opt: Option<usize> = None;
            let mut key_seen = false;
            let mut key_fn: Option<Value> = None;
            for pair in args[2..].as_chunks::<2>().0 {
                if let Some(sr) = pair[0].as_symbol_raw() {
                    match vm.heap.symbols.name(SymbolId(sr)) {
                        "INITIAL-VALUE" if initial_value.is_none() => initial_value = Some(pair[1]),
                        "FROM-END" if from_end_opt.is_none() => from_end_opt = Some(pair[1].is_truthy()),
                        "START" if start_opt.is_none() => {
                            start_opt = pair[1].as_fixnum().map(|n| n.max(0) as usize);
                        }
                        "END" if !end_seen => {
                            end_seen = true;
                            if !pair[1].is_nil() {
                                end_opt = pair[1].as_fixnum().map(|n| n.max(0) as usize);
                            }
                        }
                        "KEY" if !key_seen => {
                            key_seen = true;
                            if !pair[1].is_nil() {
                                key_fn = Some(vm.resolve_callable(pair[1])?);
                            }
                        }
                        _ => {}
                    }
                }
            }
            let from_end = from_end_opt.unwrap_or(false);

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

            if !from_end
                && start_opt.is_none()
                && end_opt.is_none()
                && key_fn.is_none()
                && (seq.is_cons() || seq.is_nil())
            {
                let mut cur = seq;
                let mut acc = if let Some(iv) = initial_value {
                    iv
                } else if let Some(cid) = cur.as_cons() {
                    let first = vm.heap.conses.car(cid);
                    cur = vm.heap.conses.cdr(cid);
                    first
                } else {
                    return vm.call_function_fast(fn_val, &[]);
                };
                while let Some(cid) = cur.as_cons() {
                    let el = vm.heap.conses.car(cid);
                    let next = vm.heap.conses.cdr(cid);
                    acc = vm.call_function_fast(fn_val, &[acc, el])?;
                    cur = next;
                }
                if !cur.is_nil() {
                    return Err(vm.make_error("TYPE-ERROR", "Proper list expected", seq));
                }
                return Ok(acc);
            }

            let mut elems = vm.sequence_elements(seq)?;

            let start = start_opt.unwrap_or(0).min(elems.len());
            let end = end_opt.unwrap_or(elems.len()).min(elems.len());
            if start > end {
                return Err(vm.make_error("TYPE-ERROR", "START exceeds END", seq));
            }
            let slice = &mut elems[start..end];
            let key_apply = |vm: &mut Vm, x: Value, kf: Option<Value>| {
                if let Some(k) = kf {
                    vm.call_function_fast(k, &[x])
                } else {
                    Ok(x)
                }
            };

            if slice.is_empty() {
                return if let Some(iv) = initial_value {
                    Ok(iv)
                } else {
                    vm.call_function_fast(fn_val, &[])
                };
            }

            if from_end {
                let (mut acc, rest_end) = if let Some(iv) = initial_value {
                    (iv, slice.len())
                } else {
                    let last = key_apply(vm, slice[slice.len() - 1], key_fn)?;
                    (last, slice.len() - 1)
                };
                for &x in slice[..rest_end].iter().rev() {
                    let kx = key_apply(vm, x, key_fn)?;
                    acc = vm.call_function_fast(fn_val, &[kx, acc])?;
                }
                Ok(acc)
            } else {
                let (mut acc, rest_start) = if let Some(iv) = initial_value {
                    (iv, 0)
                } else {
                    let first = key_apply(vm, slice[0], key_fn)?;
                    (first, 1)
                };
                for &x in &slice[rest_start..] {
                    let kx = key_apply(vm, x, key_fn)?;
                    acc = vm.call_function_fast(fn_val, &[acc, kx])?;
                }
                Ok(acc)
            }
        });

        self.def_builtin("FIND-IF", |vm, args| {
            vm.eval_seq_search_common::<false, false, false>(args, true)
        });
        self.def_builtin("FIND-IF-NOT", |vm, args| {
            vm.eval_seq_search_common::<false, false, true>(args, true)
        });
        self.def_builtin("POSITION-IF", |vm, args| {
            vm.eval_seq_search_common::<true, false, false>(args, true)
        });
        self.def_builtin("POSITION-IF-NOT", |vm, args| {
            vm.eval_seq_search_common::<true, false, true>(args, true)
        });
        self.def_builtin("COUNT-IF", |vm, args| {
            vm.eval_seq_search_common::<false, true, false>(args, true)
        });
        self.def_builtin("COUNT-IF-NOT", |vm, args| {
            vm.eval_seq_search_common::<false, true, true>(args, true)
        });
        self.def_builtin("FINISH-OUTPUT", |vm, args| {
            let target = vm.resolve_stream_target(args.first().copied().unwrap_or(Value::NIL), true);
            if target.as_instance().is_some() {
                if vm.is_fd_stream(target) {
                    let _ = vm.fd_stream_flush(target)?;
                } else if vm.is_gray_stream(target) {
                    vm.gray_finish_output(target)?;
                }
            }
            Ok(Value::NIL)
        });
        self.def_builtin("FORCE-OUTPUT", |vm, args| {
            let target = vm.resolve_stream_target(args.first().copied().unwrap_or(Value::NIL), true);
            if target.as_instance().is_some() {
                if vm.is_fd_stream(target) {
                    let _ = vm.fd_stream_flush(target)?;
                } else if vm.is_gray_stream(target) {
                    vm.gray_force_output(target)?;
                }
            }
            Ok(Value::NIL)
        });
        self.def_builtin("CLEAR-OUTPUT", |vm, args| {
            let target = vm.resolve_stream_target(args.first().copied().unwrap_or(Value::NIL), true);
            if target.as_instance().is_some() && vm.is_gray_stream(target) {
                vm.gray_clear_output(target)?;
            }
            Ok(Value::NIL)
        });
        self.def_builtin("COPY-SEQ", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "COPY-SEQ requires 1 argument", Value::NIL));
            }
            let seq = args[0];
            let elems = vm.sequence_elements(seq)?;
            if seq.is_list() {
                Ok(vm.heap.list(&elems))
            } else if vm.heap.get_str(seq).is_some() {
                let s: String = elems.into_iter().filter_map(Value::as_char).collect();
                Ok(vm.heap.alloc_mutable_string(s))
            } else {
                Ok(vm.heap.alloc_vector(elems))
            }
        });

        self.def_builtin("MAPCAN", |vm, args| {
            if args.len() < 2 {
                return Err(vm.make_error("PROGRAM-ERROR", "MAPCAN requires at least 2 arguments", Value::NIL));
            }
            let fn_val = vm.resolve_callable(args[0])?;
            let mut out = Vec::new();
            let mut cur = args[1];
            while let Some(cid) = cur.as_cons() {
                let item = vm.heap.conses.car(cid);
                let next = vm.heap.conses.cdr(cid);
                let mut sub = vm.call_function_fast(fn_val, &[item])?;
                while let Some(scid) = sub.as_cons() {
                    out.push(vm.heap.conses.car(scid));
                    sub = vm.heap.conses.cdr(scid);
                }
                if !sub.is_nil() {
                    return Err(vm.make_error("TYPE-ERROR", "Proper list expected", sub));
                }
                cur = next;
            }
            if !cur.is_nil() {
                return Err(vm.make_error("TYPE-ERROR", "Proper list expected", args[1]));
            }
            Ok(vm.heap.list(&out))
        });

        self.def_builtin("COERCE", |vm, args| {
            if args.len() != 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "COERCE requires 2 arguments",
                    Value::NIL,
                ));
            }
            let val = args[0];
            let raw_spec = args[1];
            let expanded = vm.expand_type_spec(raw_spec)?;
            let (head_name, spec_args): (String, Vec<Value>) =
                if let Some(sr) = expanded.as_symbol_raw() {
                    (vm.heap.symbols.name(SymbolId(sr)).to_string(), Vec::new())
                } else if let Ok(parts) = vm.heap.list_to_vec(expanded)
                    && let Some(h) = parts.first().and_then(|v| v.as_symbol_raw())
                {
                    (
                        vm.heap.symbols.name(SymbolId(h)).to_string(),
                        parts[1..].to_vec(),
                    )
                } else {
                    return Err(vm.make_error(
                        "ERROR",
                        "Invalid result-type in COERCE",
                        raw_spec,
                    ));
                };

            let extract_seq_elems = |vm: &mut Vm, seq: Value| -> Result<Vec<Value>, ControlSignal> {
                if seq.is_list() {
                    return vm
                        .heap
                        .list_to_vec(seq)
                        .map_err(|m| vm.make_type_error_with_expected(seq, raw_spec, &m));
                }
                if vm.is_vector_or_str(seq)
                    && vm.heap.vector_dimensions(seq).is_none_or(|d| d.len() == 1)
                {
                    let len = vm.heap.vector_active_len(seq).unwrap_or(0);
                    let mut out = Vec::with_capacity(len);
                    for i in 0..len {
                        let iv = Value::from_fixnum(i as i64);
                        out.push(vm.read_array_elem(seq, iv, iv)?);
                    }
                    return Ok(out);
                }
                Err(vm.make_type_error_with_expected(
                    seq,
                    raw_spec,
                    "COERCE expected a SEQUENCE",
                ))
            };

            let parse_dim_len = |vm: &Vm, v: Value| -> Result<Option<usize>, ControlSignal> {
                if vm.is_wildcard_type(v) {
                    return Ok(None);
                }
                if let Some(n) = vm.heap.get_int(v).filter(|&n| n >= 0) {
                    return Ok(Some(n as usize));
                }
                Err(vm.make_error("ERROR", "Invalid sequence dimension in COERCE", raw_spec))
            };

            match head_name.as_str() {
                "T" => Ok(val),
                "NIL" => Err(vm.make_type_error_with_expected(
                    val,
                    raw_spec,
                    "Cannot coerce any value to type NIL",
                )),
                "LIST" => {
                    if val.is_list() {
                        Ok(val)
                    } else {
                        let elems = extract_seq_elems(vm, val)?;
                        Ok(vm.heap.list(&elems))
                    }
                }
                "CONS" => {
                    let elems = extract_seq_elems(vm, val)?;
                    if elems.is_empty() {
                        return Err(vm.make_type_error_with_expected(
                            val,
                            raw_spec,
                            "Cannot coerce empty sequence to CONS",
                        ));
                    }
                    if val.is_cons() {
                        Ok(val)
                    } else {
                        Ok(vm.heap.list(&elems))
                    }
                }
                "NULL" => {
                    let elems = extract_seq_elems(vm, val)?;
                    if !elems.is_empty() {
                        return Err(vm.make_type_error_with_expected(
                            val,
                            raw_spec,
                            "Cannot coerce non-empty sequence to NULL",
                        ));
                    }
                    Ok(Value::NIL)
                }
                "SEQUENCE" => {
                    if val.is_list()
                        || (vm.is_vector_or_str(val)
                            && vm.heap.vector_dimensions(val).is_none_or(|d| d.len() == 1))
                    {
                        Ok(val)
                    } else {
                        Err(vm.make_type_error_with_expected(
                            val,
                            raw_spec,
                            "Cannot coerce value to SEQUENCE",
                        ))
                    }
                }
                "STRING" | "SIMPLE-STRING" | "BASE-STRING" | "SIMPLE-BASE-STRING"
                | "BIT-VECTOR" | "SIMPLE-BIT-VECTOR" | "VECTOR" | "SIMPLE-VECTOR" | "ARRAY"
                | "SIMPLE-ARRAY" => {
                    let is_simple = matches!(
                        head_name.as_str(),
                        "SIMPLE-STRING"
                            | "SIMPLE-BASE-STRING"
                            | "SIMPLE-BIT-VECTOR"
                            | "SIMPLE-VECTOR"
                            | "SIMPLE-ARRAY"
                    );
                    enum TargetKind {
                        Char,
                        Bit,
                        General,
                    }
                    let (target_kind, expected_len): (TargetKind, Option<usize>) =
                        match head_name.as_str() {
                            "STRING" | "SIMPLE-STRING" | "BASE-STRING"
                            | "SIMPLE-BASE-STRING" => {
                                let len = match spec_args.first().copied() {
                                    Some(dv) => parse_dim_len(vm, dv)?,
                                    None => None,
                                };
                                (TargetKind::Char, len)
                            }
                            "BIT-VECTOR" | "SIMPLE-BIT-VECTOR" => {
                                let len = match spec_args.first().copied() {
                                    Some(dv) => parse_dim_len(vm, dv)?,
                                    None => None,
                                };
                                (TargetKind::Bit, len)
                            }
                            "SIMPLE-VECTOR" => {
                                let len = match spec_args.first().copied() {
                                    Some(dv) => parse_dim_len(vm, dv)?,
                                    None => None,
                                };
                                (TargetKind::General, len)
                            }
                            _ => {
                                // VECTOR / ARRAY / SIMPLE-ARRAY: (head [elem-type [dim-spec]])
                                let elem_kind = match spec_args.first().copied() {
                                    Some(et) if !vm.is_wildcard_type(et) => {
                                        let ename = vm.type_spec_head_name(et).unwrap_or("");
                                        if matches!(
                                            ename,
                                            "CHARACTER" | "BASE-CHAR" | "STANDARD-CHAR"
                                        ) {
                                            TargetKind::Char
                                        } else if ename == "BIT" {
                                            TargetKind::Bit
                                        } else {
                                            TargetKind::General
                                        }
                                    }
                                    _ => {
                                        if val.is_list() {
                                            TargetKind::General
                                        } else if vm.is_real_str(val) {
                                            TargetKind::Char
                                        } else if val.as_vector().is_some_and(|(sub, _)| sub == 5) {
                                            TargetKind::Bit
                                        } else {
                                            TargetKind::General
                                        }
                                    }
                                };
                                let len = match spec_args.get(1).copied() {
                                    Some(dv) if !vm.is_wildcard_type(dv) => {
                                        if let Some(n) = vm.heap.get_int(dv) {
                                            if matches!(head_name.as_str(), "ARRAY" | "SIMPLE-ARRAY")
                                            {
                                                // `(array * 1)` means rank 1 of any length; rank != 1 cannot come from a sequence
                                                if n != 1 {
                                                    return Err(vm.make_type_error_with_expected(
                                                        val,
                                                        raw_spec,
                                                        "COERCE cannot create multi-dimensional array from sequence",
                                                    ));
                                                }
                                                None
                                            } else if n >= 0 {
                                                Some(n as usize)
                                            } else {
                                                return Err(vm.make_error(
                                                    "ERROR",
                                                    "Negative vector length in COERCE",
                                                    raw_spec,
                                                ));
                                            }
                                        } else if let Ok(dims) = vm.heap.list_to_vec(dv) {
                                            if dims.len() != 1 {
                                                return Err(vm.make_type_error_with_expected(
                                                    val,
                                                    raw_spec,
                                                    "COERCE cannot create non-1D array from sequence",
                                                ));
                                            }
                                            parse_dim_len(vm, dims[0])?
                                        } else {
                                            return Err(vm.make_error(
                                                "ERROR",
                                                "Invalid array dimensions in COERCE",
                                                raw_spec,
                                            ));
                                        }
                                    }
                                    _ => None,
                                };
                                (elem_kind, len)
                            }
                        };

                    let elems = extract_seq_elems(vm, val)?;
                    if let Some(exp_n) = expected_len
                        && elems.len() != exp_n
                    {
                        return Err(vm.make_type_error_with_expected(
                            val,
                            raw_spec,
                            "Sequence length mismatch in COERCE",
                        ));
                    }
                    let val_simple = vm.heap.vector_fill_pointer(val).is_none()
                        && !vm.heap.vector_adjustable(val)
                        && vm.heap.vector_dimensions(val).is_none_or(|d| d.len() == 1);
                    match target_kind {
                        TargetKind::Char => {
                            if vm.is_real_str(val) && (!is_simple || val_simple) {
                                return Ok(val);
                            }
                            let mut s = String::with_capacity(elems.len());
                            for e in elems {
                                let Some(ch) = e.as_char() else {
                                    let exp_ty = vm.heap.symbols.intern_cl("CHARACTER");
                                    return Err(vm.make_type_error_with_expected(
                                        e,
                                        exp_ty,
                                        "String COERCE expects CHARACTER elements",
                                    ));
                                };
                                s.push(ch);
                            }
                            Ok(vm.heap.alloc_str(&s))
                        }
                        TargetKind::Bit => {
                            if val.as_vector().is_some_and(|(sub, _)| sub == 5)
                                && vm.is_vector_or_str(val)
                                && (!is_simple || val_simple)
                            {
                                return Ok(val);
                            }
                            let mut bits = Vec::with_capacity(elems.len());
                            for e in elems {
                                if e == Value::from_fixnum(0) {
                                    bits.push(0u8);
                                } else if e == Value::from_fixnum(1) {
                                    bits.push(1u8);
                                } else {
                                    let exp_ty = vm.heap.symbols.intern_cl("BIT");
                                    return Err(vm.make_type_error_with_expected(
                                        e,
                                        exp_ty,
                                        "BIT-VECTOR COERCE expects BIT elements (0 or 1)",
                                    ));
                                }
                            }
                            Ok(vm.heap.alloc_bit_vector(bits, None, false))
                        }
                        TargetKind::General => {
                            let is_general_vec = vm.is_vector_or_str(val)
                                && !vm.is_real_str(val)
                                && val.as_vector().is_some_and(|(sub, _)| sub == 0);
                            if is_general_vec && (!is_simple || val_simple) {
                                return Ok(val);
                            }
                            if !is_simple
                                && matches!(head_name.as_str(), "VECTOR" | "ARRAY")
                                && vm.is_vector_or_str(val)
                                && val_simple
                            {
                                return Ok(val);
                            }
                            Ok(vm.heap.alloc_vector(elems))
                        }
                    }
                }
                "CHARACTER" | "BASE-CHAR" | "STANDARD-CHAR" => {
                    let ch = if let Some(c) = val.as_char() {
                        c
                    } else if let Some(s) = vm.is_real_str(val).then(|| vm.heap.get_str(val)).flatten()
                        && s.chars().count() == 1
                    {
                        s.chars().next().unwrap()
                    } else if let Some(sr) = val.as_symbol_raw()
                        && vm.heap.symbols.name(SymbolId(sr)).chars().count() == 1
                    {
                        vm.heap.symbols.name(SymbolId(sr)).chars().next().unwrap()
                    } else {
                        return Err(vm.make_type_error_with_expected(
                            val,
                            raw_spec,
                            "Cannot coerce value to CHARACTER",
                        ));
                    };
                    if head_name == "STANDARD-CHAR"
                        && !(ch == '\n' || (' '..='~').contains(&ch))
                    {
                        return Err(vm.make_type_error_with_expected(
                            val,
                            raw_spec,
                            "Character is not a STANDARD-CHAR",
                        ));
                    }
                    Ok(Value::from_char(ch))
                }
                "FUNCTION" => {
                    if val.tag() == Tag::Function {
                        return Ok(val);
                    }
                    if let Some(sr) = val.as_symbol_raw() {
                        let sym = SymbolId(sr);
                        let sym_name = vm.heap.symbols.name(sym);
                        let is_special_op = vm.heap.symbols.find_in(vm.heap.symbols.cl_pkg, sym_name)
                            == Some(sym)
                            && matches!(
                                sym_name,
                                "BLOCK"
                                    | "CATCH"
                                    | "EVAL-WHEN"
                                    | "FLET"
                                    | "FUNCTION"
                                    | "GO"
                                    | "IF"
                                    | "LABELS"
                                    | "LET"
                                    | "LET*"
                                    | "LOAD-TIME-VALUE"
                                    | "LOCALLY"
                                    | "MACROLET"
                                    | "MULTIPLE-VALUE-CALL"
                                    | "MULTIPLE-VALUE-PROG1"
                                    | "PROGN"
                                    | "PROGV"
                                    | "QUOTE"
                                    | "RETURN-FROM"
                                    | "SETQ"
                                    | "SYMBOL-MACROLET"
                                    | "TAGBODY"
                                    | "THE"
                                    | "THROW"
                                    | "UNWIND-PROTECT"
                            );
                        if vm.heap.symbols.get(sym).is_macro
                            || vm.is_builtin_cl_macro(sym)
                            || is_special_op
                        {
                            return Err(vm.make_type_error_with_expected(
                                val,
                                raw_spec,
                                "Cannot coerce a macro or special operator to FUNCTION",
                            ));
                        }
                        return vm.resolve_callable(val);
                    }
                    if let Some(cid) = val.as_cons() {
                        let car = vm.heap.conses.car(cid);
                        if let Some(sr) = car.as_symbol_raw() {
                            let cname = vm.heap.symbols.name(SymbolId(sr));
                            if cname == "LAMBDA" {
                                return vm.eval(val, &mut LexicalEnv::new());
                            }
                            if cname == "SETF" {
                                let cdr = vm.heap.conses.cdr(cid);
                                if let Some(cid2) = cdr.as_cons()
                                    && vm.heap.conses.cdr(cid2).is_nil()
                                    && let Some(fn_sr) = vm.heap.conses.car(cid2).as_symbol_raw()
                                    && let Some(&sfn) = vm.setf_functions.get(&SymbolId(fn_sr))
                                {
                                    return Ok(sfn);
                                }
                            }
                        }
                    }
                    Err(vm.make_type_error_with_expected(
                        val,
                        raw_spec,
                        "Cannot coerce value to FUNCTION",
                    ))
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
                    if val.as_f32().is_some() {
                        Ok(val)
                    } else {
                        let f = vm.num_to_f64(val)?;
                        Ok(Value::from_f32(f as f32))
                    }
                }
                "DOUBLE-FLOAT" | "LONG-FLOAT" => {
                    if vm.heap.get_double_f64(val).is_some() {
                        Ok(val)
                    } else {
                        let f = vm.num_to_f64(val)?;
                        Ok(vm.heap.alloc_f64(f))
                    }
                }
                "COMPLEX" => {
                    let elem_ty = spec_args
                        .first()
                        .and_then(|v| vm.type_spec_head_name(*v))
                        .map(str::to_string);
                    let coerce_part = |vm: &mut Vm, x: Value, et: Option<&str>| -> Result<Value, ControlSignal> {
                        match et {
                            Some("SINGLE-FLOAT" | "SHORT-FLOAT") => {
                                Ok(Value::from_f32(vm.num_to_f64(x)? as f32))
                            }
                            Some("DOUBLE-FLOAT" | "LONG-FLOAT") => {
                                Ok(vm.heap.alloc_f64(vm.num_to_f64(x)?))
                            }
                            Some("FLOAT") => {
                                if x.as_f32().is_some() || vm.heap.get_f64(x).is_some() {
                                    Ok(x)
                                } else {
                                    Ok(Value::from_f32(vm.num_to_f64(x)? as f32))
                                }
                            }
                            Some("RATIONAL") => {
                                if vm.heap.is_rational(x) {
                                    Ok(x)
                                } else {
                                    Err(vm.make_type_error_with_expected(
                                        val,
                                        raw_spec,
                                        "Cannot coerce float part to RATIONAL",
                                    ))
                                }
                            }
                            _ => Ok(x),
                        }
                    };
                    if let Some((re, im)) = vm.heap.get_complex(val) {
                        if let Some(ref et) = elem_ty {
                            let new_re = coerce_part(vm, re, Some(et.as_str()))?;
                            let new_im = coerce_part(vm, im, Some(et.as_str()))?;
                            Ok(vm.heap.alloc_complex(new_re, new_im))
                        } else {
                            Ok(val)
                        }
                    } else if vm.heap.is_rational(val) {
                        match elem_ty.as_deref() {
                            Some("SINGLE-FLOAT" | "SHORT-FLOAT" | "FLOAT") => {
                                let f = vm.num_to_f64(val)? as f32;
                                Ok(vm
                                    .heap
                                    .alloc_complex(Value::from_f32(f), Value::from_f32(0.0)))
                            }
                            Some("DOUBLE-FLOAT" | "LONG-FLOAT") => {
                                let re = vm.heap.alloc_f64(vm.num_to_f64(val)?);
                                let im = vm.heap.alloc_f64(0.0);
                                Ok(vm.heap.alloc_complex(re, im))
                            }
                            _ => Ok(val),
                        }
                    } else if val.as_f32().is_some() || vm.heap.get_f64(val).is_some() {
                        let new_re = coerce_part(vm, val, elem_ty.as_deref())?;
                        let zero = if new_re.as_f32().is_some() {
                            Value::from_f32(0.0)
                        } else {
                            vm.heap.alloc_f64(0.0)
                        };
                        Ok(vm.heap.alloc_complex(new_re, zero))
                    } else {
                        Err(vm.make_type_error_with_expected(
                            val,
                            raw_spec,
                            "Cannot coerce value to COMPLEX",
                        ))
                    }
                }
                _ => {
                    if vm.check_typep(val, raw_spec)? {
                        Ok(val)
                    } else {
                        Err(vm.make_type_error_with_expected(
                            val,
                            raw_spec,
                            "Cannot coerce value to requested type",
                        ))
                    }
                }
            }
        });

        // String & Character Primitives (`STRING-UPCASE`, `STRING-DOWNCASE`, `STRING-CAPITALIZE`, `CHAR`, `STRING=`, `SUBSEQ`, `CONCATENATE`)
        fn string_case_fn<const MODE: u8>(
            vm: &mut Vm,
            args: &[Value],
        ) -> Result<Value, ControlSignal> {
            if args.is_empty() {
                return Err(vm.make_error("PROGRAM-ERROR", "String case function requires at least 1 argument", Value::NIL));
            }
            if !(args.len() - 1).is_multiple_of(2) {
                return Err(vm.make_error("PROGRAM-ERROR", "Odd number of keyword arguments", Value::NIL));
            }
            let raw = vm.string_designator_exact(args[0])?;
            let chars: Vec<char> = raw.chars().collect();
            let mut start = 0usize;
            let mut end = chars.len();
            for pair in args.get(1..).unwrap_or(&[]).as_chunks::<2>().0 {
                match vm.designator_str(pair[0]).as_str() {
                    "START" => {
                        start = pair[1].as_fixnum().unwrap_or(0).max(0) as usize;
                    }
                    "END" => {
                        if !pair[1].is_nil() {
                            end = pair[1].as_fixnum().unwrap_or(0).max(0) as usize;
                        }
                    }
                    _ => {}
                }
            }
            let s = start.min(chars.len());
            let e = end.min(chars.len()).max(s);
            let mut out = String::with_capacity(raw.len());
            for &c in &chars[..s] {
                out.push(c);
            }
            let mut cap_next = true;
            for &c in &chars[s..e] {
                match MODE {
                    0 => out.extend(c.to_uppercase()),
                    1 => out.extend(c.to_lowercase()),
                    _ => {
                        if c.is_alphanumeric() {
                            if cap_next {
                                out.extend(c.to_uppercase());
                                cap_next = false;
                            } else {
                                out.extend(c.to_lowercase());
                            }
                        } else {
                            out.push(c);
                            cap_next = true;
                        }
                    }
                }
            }
            for &c in &chars[e..] {
                out.push(c);
            }
            Ok(vm.heap.alloc_str(&out))
        }
        self.def_builtin("STRING-UPCASE", string_case_fn::<0>);
        self.def_builtin("STRING-DOWNCASE", string_case_fn::<1>);
        self.def_builtin("STRING-CAPITALIZE", string_case_fn::<2>);
        let read_char_at = |vm: &mut Self, args: &[Value]| -> Result<Value, ControlSignal> {
            if args.len() != 2 {
                return Err(vm.make_error("PROGRAM-ERROR", "CHAR/SCHAR requires 2 arguments", Value::NIL));
            }
            if vm.heap.get_str(args[0]).is_none() {
                return Err(vm.make_error("TYPE-ERROR", "Expected STRING", args[0]));
            }
            let idx = args[1].as_fixnum().filter(|&n| n >= 0).ok_or_else(|| {
                vm.make_error("TYPE-ERROR", "Expected non-negative index", args[1])
            })? as usize;
            let ch = vm
                .heap
                .get_char_at(args[0], idx)
                .map_err(|m| vm.make_error("INDEX-ERROR", &m, args[1]))?;
            Ok(Value::from_char(ch))
        };
        self.def_builtin("CHAR", read_char_at);
        self.def_builtin("SCHAR", read_char_at);
        self.def_builtin("SUBSEQ", |vm, args| {
            if args.len() < 2 || args.len() > 3 {
                return Err(vm.make_error("PROGRAM-ERROR", "SUBSEQ requires 2 or 3 arguments", Value::NIL));
            }
            vm.subseq_value(args[0], args[1], args.get(2).copied())
        });
        self.def_builtin("CONCATENATE", |vm, args| {
            if args.is_empty() {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "CONCATENATE requires a result-type argument",
                    Value::NIL,
                ));
            }
            let rtype = args[0];
            let seqs = &args[1..];
            let head_name: Option<String> = if let Some(sr) = rtype.as_symbol_raw() {
                Some(vm.heap.symbols.name(SymbolId(sr)).to_string())
            } else if let Some(cid) = rtype.as_cons()
                && let Some(sr) = vm.heap.conses.car(cid).as_symbol_raw()
            {
                Some(vm.heap.symbols.name(SymbolId(sr)).to_string())
            } else {
                None
            };
            match head_name.as_deref() {
                Some("STRING" | "SIMPLE-STRING" | "BASE-STRING" | "SIMPLE-BASE-STRING") => {
                    concat_str_values(vm, seqs)
                }
                Some("LIST" | "CONS" | "NULL") => {
                    let mut out = Vec::new();
                    for &s in seqs {
                        out.extend(vm.sequence_elements(s)?);
                    }
                    if head_name.as_deref() == Some("NULL") && !out.is_empty() {
                        return Err(vm.make_error(
                            "TYPE-ERROR",
                            "CONCATENATE result-type NULL requires empty result",
                            rtype,
                        ));
                    }
                    if head_name.as_deref() == Some("CONS") && out.is_empty() {
                        return Err(vm.make_error(
                            "TYPE-ERROR",
                            "CONCATENATE result-type CONS requires non-empty result",
                            rtype,
                        ));
                    }
                    Ok(vm.heap.list(&out))
                }
                Some("BIT-VECTOR" | "SIMPLE-BIT-VECTOR") => {
                    let mut bits = Vec::new();
                    for &s in seqs {
                        for el in vm.sequence_elements(s)? {
                            match el.as_fixnum() {
                                Some(0) => bits.push(0),
                                Some(1) => bits.push(1),
                                _ => {
                                    return Err(vm.make_error(
                                        "TYPE-ERROR",
                                        "CONCATENATE BIT-VECTOR element must be 0 or 1",
                                        el,
                                    ));
                                }
                            }
                        }
                    }
                    Ok(vm.heap.alloc_bit_vector(bits, None, false))
                }
                Some("VECTOR" | "SIMPLE-VECTOR" | "ARRAY" | "SIMPLE-ARRAY" | "SEQUENCE") => {
                    // Check for `(vector character ...)` / `(simple-array character ...)`
                    let elem_is_char = if let Some(cid) = rtype.as_cons()
                        && let Some(cdr_cid) = vm.heap.conses.cdr(cid).as_cons()
                        && let Some(esr) = vm.heap.conses.car(cdr_cid).as_symbol_raw()
                    {
                        matches!(
                            vm.heap.symbols.name(SymbolId(esr)),
                            "CHARACTER" | "BASE-CHAR" | "STANDARD-CHAR"
                        )
                    } else {
                        false
                    };
                    if elem_is_char {
                        return concat_str_values(vm, seqs);
                    }
                    let mut out = Vec::new();
                    for &s in seqs {
                        out.extend(vm.sequence_elements(s)?);
                    }
                    Ok(vm.heap.alloc_vector(out))
                }
                _ => Err(vm.make_error(
                    "TYPE-ERROR",
                    "CONCATENATE result-type is not a valid sequence type",
                    rtype,
                )),
            }
        });

        self.register_sbcl_compat_packages();
        self.register_os_compat_packages();
        self.register_threads_cltl2_sprof();
        self.register_debug_builtins();
        self.register_ecosystem_intrinsics();
        self.register_compiler_ext_builtins();
    }

    fn resolve_or_compile_fn_bc(&mut self, sym_val: Value) -> Option<(SymbolId, u32)> {
        let sym_raw = sym_val.as_symbol_raw()?;
        let sym = SymbolId(sym_raw);
        let fn_val = self.heap.symbols.get(sym).function;
        let bc_idx = match fn_val.as_function()? {
            (2, bc) => bc,
            (0, c_idx) => {
                if let Some(existing) = self.closures[c_idx as usize].compiled_bc {
                    existing
                } else {
                    self.compile_closure_idx(c_idx as usize).ok().flatten()?
                }
            }
            _ => return None,
        };
        Some((sym, bc_idx))
    }

    fn register_compiler_ext_builtins(&mut self) {
        self.def_builtin_in_pkg("RUCL-EXT", "INFERRED-TYPE", |vm, args| {
            let Some(&sym_val) = args.first() else {
                return Ok(Value::NIL);
            };
            let Some((sym, bc_idx)) = vm.resolve_or_compile_fn_bc(sym_val) else {
                return Ok(Value::NIL);
            };
            if let Some(ref ty_str) = vm.bytecode_chunks[bc_idx as usize].inferred_return_type {
                return Ok(vm.heap.alloc_str(ty_str));
            }
            if let Some(ftype) = vm.declared_ftypes.get(&sym) {
                let s = ftype.ret.to_string();
                return Ok(vm.heap.alloc_str(&s));
            }
            Ok(Value::NIL)
        });

        self.def_builtin_in_pkg("RUCL-EXT", "COMPILER-NOTES", |vm, args| {
            let notes = if let Some(&sym_val) = args.first().filter(|v| !v.is_nil()) {
                if let Some((sym, _)) = vm.resolve_or_compile_fn_bc(sym_val) {
                    vm.fn_opt_notes.get(&sym).cloned().unwrap_or_default()
                } else {
                    Vec::new()
                }
            } else {
                vm.last_opt_notes.clone()
            };
            let text = compiler_opt::format_notes_human(&notes);
            Ok(vm.heap.alloc_str(&text))
        });

        self.def_builtin_in_pkg("RUCL-EXT", "COMPILER-NOTES-JSON", |vm, args| {
            let notes = if let Some(&sym_val) = args.first().filter(|v| !v.is_nil()) {
                if let Some((sym, _)) = vm.resolve_or_compile_fn_bc(sym_val) {
                    vm.fn_opt_notes.get(&sym).cloned().unwrap_or_default()
                } else {
                    Vec::new()
                }
            } else {
                vm.last_opt_notes.clone()
            };
            let json = compiler_opt::format_notes_json(&notes);
            Ok(vm.heap.alloc_str(&json))
        });
    }

}

pub(crate) fn real_div_rem<const MODE: u8>(
    vm: &mut Vm,
    a_val: Value,
    b_val: Value,
) -> Result<(Value, Value), ControlSignal> {
    // MODE: 0 = FLOOR, 1 = TRUNCATE, 2 = CEILING
    if let (Some(a), Some(b)) = (vm.heap.get_bigint(a_val), vm.heap.get_bigint(b_val)) {
        let Some((mut q, _)) = a.div_rem(&b) else {
            return Err(vm.make_error("DIVISION-BY-ZERO", "Division by zero", b_val));
        };
        let r_trunc = a.sub(&q.mul(&b));
        match MODE {
            0 if !r_trunc.is_zero() && (a.is_negative() != b.is_negative()) => {
                q = q.sub(&BigInt::one());
            }
            2 if !r_trunc.is_zero() && (a.is_negative() == b.is_negative()) => {
                q = q.add(&BigInt::one());
            }
            _ => {}
        }
        let r = a.sub(&q.mul(&b));
        return Ok((vm.heap.alloc_bigint(q), vm.heap.alloc_bigint(r)));
    }
    if let (Some((n1, d1)), Some((n2, d2))) = (
        vm.heap.get_rational_big(a_val),
        vm.heap.get_rational_big(b_val),
    ) {
        let num = n1.mul(&d2);
        let den = d1.mul(&n2);
        let Some((mut q, rem)) = num.div_rem(&den) else {
            return Err(vm.make_error("DIVISION-BY-ZERO", "Division by zero", b_val));
        };
        match MODE {
            0 if !rem.is_zero() && (num.is_negative() != den.is_negative()) => {
                q = q.sub(&BigInt::one());
            }
            2 if !rem.is_zero() && (num.is_negative() == den.is_negative()) => {
                q = q.add(&BigInt::one());
            }
            _ => {}
        }
        let r_num = num.sub(&q.mul(&den));
        let r_den = d1.mul(&d2);
        let rem_val = vm
            .heap
            .alloc_ratio_big(r_num, r_den)
            .map_err(|m| vm.make_error("DIVISION-BY-ZERO", &m, b_val))?;
        return Ok((vm.heap.alloc_bigint(q), rem_val));
    }
    let fa = vm.num_to_f64(a_val)?;
    let fb = vm.num_to_f64(b_val)?;
    if fb == 0.0 {
        return Err(vm.make_error("DIVISION-BY-ZERO", "Division by zero", b_val));
    }
    let ratio = fa / fb;
    let qf = match MODE {
        0 => ratio.floor(),
        1 => ratio.trunc(),
        _ => ratio.ceil(),
    };
    let rf = fa - qf * fb;
    let is_double =
        vm.heap.get_double_f64(a_val).is_some() || vm.heap.get_double_f64(b_val).is_some();
    let rv = if is_double {
        vm.heap.alloc_f64(rf)
    } else {
        Value::from_f32(rf as f32)
    };
    Ok((vm.heap.alloc_int(qf as i128), rv))
}

/// Single-pass string concatenation across `ShortStr`, heap strings, and character sequences.
#[inline]
pub(crate) fn concat_str_values(vm: &mut Vm, args: &[Value]) -> Result<Value, ControlSignal> {
    let mut stack_buf = [0u8; 64];
    let mut stack_len = 0usize;
    let mut spill: Option<String> = None;

    #[inline(always)]
    fn push_str(
        stack_buf: &mut [u8; 64],
        stack_len: &mut usize,
        spill: &mut Option<String>,
        s: &str,
    ) {
        if let Some(out) = spill.as_mut() {
            out.push_str(s);
            return;
        }
        let next = *stack_len + s.len();
        if next <= stack_buf.len() {
            stack_buf[*stack_len..next].copy_from_slice(s.as_bytes());
            *stack_len = next;
        } else {
            let mut out = String::with_capacity(next);
            out.push_str(std::str::from_utf8(&stack_buf[..*stack_len]).expect("valid utf8 prefix"));
            out.push_str(s);
            *spill = Some(out);
        }
    }

    for &arg in args {
        if let Some((buf, len)) = arg.as_short_str_bytes() {
            let s = std::str::from_utf8(&buf[..len]).expect("valid short str utf8");
            push_str(&mut stack_buf, &mut stack_len, &mut spill, s);
        } else if vm
            .heap
            .with_str(arg, |s| {
                push_str(&mut stack_buf, &mut stack_len, &mut spill, s);
            })
            .is_some()
        {
        } else {
            let elems = vm.sequence_elements(arg)?;
            for ch_val in elems {
                let Some(ch) = ch_val.as_char() else {
                    return Err(vm.make_error("TYPE-ERROR", "Expected CHARACTER", ch_val));
                };
                let mut tmp = [0u8; 4];
                let s = ch.encode_utf8(&mut tmp);
                push_str(&mut stack_buf, &mut stack_len, &mut spill, s);
            }
        }
    }

    if let Some(owned) = spill {
        Ok(vm.heap.alloc_owned_str(owned))
    } else if stack_len <= 6 {
        let s = std::str::from_utf8(&stack_buf[..stack_len]).expect("valid utf8");
        Ok(Value::from_short_str(s).expect("<= 6 bytes"))
    } else {
        let s = std::str::from_utf8(&stack_buf[..stack_len]).expect("valid utf8");
        Ok(vm.heap.alloc_owned_str(s.to_owned()))
    }
}
