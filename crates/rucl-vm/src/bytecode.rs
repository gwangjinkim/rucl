//! Tier-1 Bytecode Compiler & Fast Stack/Register VM (`crates/rucl-vm/src/bytecode.rs`).
//!
//! Compiles macro-expanded Common Lisp forms (`quote`, `if`, `progn`, `let`, `let*`,
//! `setq`, `tagbody`, `go`, `block`, `return-from`, `defun`, arithmetic, and function calls)
//! into a flat `Vec<Op>` instruction stream with constant pool & fast fixnum intrinsics.

use crate::{ControlSignal, LexicalEnv, ParamPattern, Vm};
use rucl_core::{Heap, SymbolId, Tag, Value};
use rucl_reader::Reader;
use std::collections::HashMap;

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
    /// Load dynamic/global variable `SymbolId`.
    GetGlobal(SymbolId),
    /// Store top of stack into dynamic/global variable `SymbolId` (keeps value on stack).
    SetGlobal(SymbolId),
    /// Load function cell of global `SymbolId` (`#'sym`).
    GetGlobalFn(SymbolId),
    /// Unconditional jump to instruction `target_pc`.
    Jump(u32),
    /// Pop top of stack; if `NIL`, jump to `target_pc`.
    JumpIfNil(u32),
    /// Pop top of stack; if non-`NIL`, jump to `target_pc`.
    JumpIfTruthy(u32),
    /// Specialized intrinsics (execute without argument vector alloc!).
    Add2,
    Sub2,
    Mul2,
    NumEq2,
    Lt2,
    Gt2,
    Le2,
    Ge2,
    Eq2,
    Not,
    Cons,
    Car,
    Cdr,
    /// Pop primary return value and push `n_vars` bindings from `vm.multiple_values` onto stack.
    BindMultipleValues(u16),
    /// Call global function `SymbolId` with `argc` arguments on the stack.
    CallGlobal {
        sym: SymbolId,
        argc: u8,
    },
    /// Return top of stack from current bytecode chunk.
    Return,
    /// Pop top of stack, truncate stack to `frame_base + keep_locals`, and push top value back.
    TrimLocals(u16),
    /// Truncate stack unconditionally to `frame_base + keep_locals` (for `go` jumps).
    Truncate(u16),
}

/// A compiled bytecode chunk (either top-level script or a compiled `defun` function).
#[derive(Clone, Debug, Default)]
pub struct BytecodeChunk {
    pub name: Option<SymbolId>,
    pub arity: u16,
    pub code: Vec<Op>,
    pub consts: Vec<Value>,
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

struct CompilerScope {
    /// Active lexical variables mapped to exact `frame_base + stack_slot` offsets.
    locals: Vec<(SymbolId, u16)>,
    /// Outer lexical variables present in a closure's captured `LexicalEnv` (`!env.vars.is_empty()`).
    /// Referenced only if mentioned without local shadowing -> triggers `COMPILE-BAILOUT`.
    captured_env_vars: Vec<SymbolId>,
    /// Current operand + local stack depth relative to `frame_base`.
    stack_depth: u16,
    /// Active `(tagbody ...)` labels -> `(label_val, target_pc_opt, pending_jumps, stack_depth)`
    tagbody_tags: Vec<(Value, Option<u32>, Vec<usize>, u16)>,
    /// Active `(block name ...)` -> `(block_sym, pending_exit_jumps, stack_depth)`
    blocks: Vec<(SymbolId, Vec<usize>, u16)>,
    /// When `false` (top-level expression thunk compilation), `DEFUN` bails out cleanly to Tier-0.
    allow_defun: bool,
}

impl CompilerScope {
    fn new() -> Self {
        Self {
            locals: Vec::new(),
            captured_env_vars: Vec::new(),
            stack_depth: 0,
            tagbody_tags: Vec::new(),
            blocks: Vec::new(),
            allow_defun: true,
        }
    }

    fn push_param(&mut self, sym: SymbolId) {
        let slot = self.stack_depth;
        self.locals.push((sym, slot));
        self.stack_depth += 1;
    }

    fn resolve_local(&self, sym: SymbolId) -> Option<u16> {
        self.locals
            .iter()
            .rev()
            .find(|&&(s, _)| s == sym)
            .map(|&(_, slot)| slot)
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum CompileOp {
    Quote,
    Progn,
    If,
    When,
    Unless,
    Cond,
    And,
    Or,
    Prog1,
    Setq,
    Setf,
    Incf,
    Decf,
    Push,
    Pop,
    Let,
    LetStar,
    MultipleValueBind,
    Block,
    ReturnFrom,
    Tagbody,
    Go,
    Defun,
    Function,
    Lambda,
    WithMutex,
    Add,
    Sub,
    Mul,
    Inc1,
    Dec1,
    NumEq,
    Lt,
    Gt,
    Le,
    Ge,
    Eq,
    Not,
    Cons,
    Car,
    Cdr,
    Bailout,
    Call,
}

#[inline]
fn classify_compile_op(name: &str) -> CompileOp {
    match name {
        "QUOTE" => CompileOp::Quote,
        "PROGN" | "LOCALLY" => CompileOp::Progn,
        "IF" => CompileOp::If,
        "WHEN" => CompileOp::When,
        "UNLESS" => CompileOp::Unless,
        "COND" => CompileOp::Cond,
        "AND" => CompileOp::And,
        "OR" => CompileOp::Or,
        "PROG1" => CompileOp::Prog1,
        "SETQ" => CompileOp::Setq,
        "SETF" => CompileOp::Setf,
        "INCF" => CompileOp::Incf,
        "DECF" => CompileOp::Decf,
        "PUSH" => CompileOp::Push,
        "POP" => CompileOp::Pop,
        "LET" => CompileOp::Let,
        "LET*" => CompileOp::LetStar,
        "MULTIPLE-VALUE-BIND" => CompileOp::MultipleValueBind,
        "BLOCK" => CompileOp::Block,
        "RETURN-FROM" => CompileOp::ReturnFrom,
        "TAGBODY" => CompileOp::Tagbody,
        "GO" => CompileOp::Go,
        "DEFUN" => CompileOp::Defun,
        "FUNCTION" => CompileOp::Function,
        "LAMBDA" => CompileOp::Lambda,
        "WITH-MUTEX" | "WITH-RECURSIVE-LOCK" => CompileOp::WithMutex,
        "+" => CompileOp::Add,
        "-" => CompileOp::Sub,
        "*" => CompileOp::Mul,
        "1+" => CompileOp::Inc1,
        "1-" => CompileOp::Dec1,
        "=" => CompileOp::NumEq,
        "<" => CompileOp::Lt,
        ">" => CompileOp::Gt,
        "<=" => CompileOp::Le,
        ">=" => CompileOp::Ge,
        "EQ" => CompileOp::Eq,
        "NOT" | "NULL" => CompileOp::Not,
        "CONS" => CompileOp::Cons,
        "CAR" => CompileOp::Car,
        "CDR" => CompileOp::Cdr,
        "LOOP"
        | "DO"
        | "DO*"
        | "FLET"
        | "LABELS"
        | "MACROLET"
        | "SYMBOL-MACROLET"
        | "DEFMACRO"
        | "DEFVAR"
        | "DEFPARAMETER"
        | "DEFCONSTANT"
        | "DEFSTRUCT"
        | "DEFCLASS"
        | "DEFINE-CONDITION"
        | "DEFGENERIC"
        | "DEFMETHOD"
        | "CASE"
        | "ECASE"
        | "TYPECASE"
        | "ETYPECASE"
        | "DESTRUCTURING-BIND"
        | "MULTIPLE-VALUE-SETQ"
        | "MULTIPLE-VALUE-LIST"
        | "MULTIPLE-VALUE-CALL"
        | "MULTIPLE-VALUE-PROG1"
        | "CATCH"
        | "THROW"
        | "UNWIND-PROTECT"
        | "HANDLER-CASE"
        | "IGNORE-ERRORS"
        | "RESTART-CASE"
        | "WITH-SLOTS"
        | "WITH-OUTPUT-TO-STRING"
        | "WITH-INPUT-FROM-STRING"
        | "WITH-OPEN-FILE"
        | "DEFPACKAGE"
        | "IN-PACKAGE"
        | "PROGV"
        | "PROG2"
        | "PSETQ"
        | "PSETF"
        | "ROTATEF"
        | "SHIFTF" => CompileOp::Bailout,
        _ => CompileOp::Call,
    }
}

/// Returns `true` if `form` mentions any outer lexical variable from `locals`
/// or `captured_env_vars` outside `QUOTE` forms and outside `shadowed` parameter bindings.
fn form_captures_outer_local(
    form: Value,
    locals: &[(SymbolId, u16)],
    captured_env_vars: &[SymbolId],
    shadowed: &[SymbolId],
    heap: &Heap,
) -> bool {
    if locals.is_empty() && captured_env_vars.is_empty() {
        return false;
    }
    match form.tag() {
        Tag::Symbol => {
            let sym = SymbolId(form.as_symbol_raw().unwrap());
            !shadowed.contains(&sym)
                && (locals.iter().any(|&(s, _)| s == sym) || captured_env_vars.contains(&sym))
        }
        Tag::Cons => {
            let mut cur = form;
            if let Some(cid) = cur.as_cons() {
                let head = heap.conses.car(cid);
                if let Some(s) = head.as_symbol_raw()
                    && heap.symbols.name(SymbolId(s)) == "QUOTE"
                {
                    return false;
                }
            }
            while let Some(cid) = cur.as_cons() {
                if form_captures_outer_local(
                    heap.conses.car(cid),
                    locals,
                    captured_env_vars,
                    shadowed,
                    heap,
                ) {
                    return true;
                }
                cur = heap.conses.cdr(cid);
            }
            if !cur.is_nil() {
                return form_captures_outer_local(cur, locals, captured_env_vars, shadowed, heap);
            }
            false
        }
        _ => false,
    }
}

impl Vm {
    /// Compile and execute a Common Lisp source string using the Tier-1 Bytecode Compiler & VM!
    pub fn compile_and_run_bytecode(&mut self, src: &str) -> Result<Value, ControlSignal> {
        let forms = Reader::read_all(src, &mut self.heap)
            .map_err(|e| self.make_error("READER-ERROR", &e.to_string(), Value::NIL))?;
        let mut last = Value::NIL;
        for form in forms {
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
        Ok(chunk)
    }

    fn emit_load_var(
        &self,
        target_sym: SymbolId,
        chunk: &mut BytecodeChunk,
        scope: &mut CompilerScope,
    ) -> Result<(), ControlSignal> {
        if !self.heap.symbols.get(target_sym).is_special {
            if let Some(slot) = scope.resolve_local(target_sym) {
                chunk.emit(Op::GetLocal(slot));
                scope.stack_depth += 1;
                return Ok(());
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
        scope: &CompilerScope,
    ) -> Result<(), ControlSignal> {
        if !self.heap.symbols.get(target_sym).is_special {
            if let Some(slot) = scope.resolve_local(target_sym) {
                chunk.emit(Op::SetLocal(slot));
                return Ok(());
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

    fn compile_noncapturing_lambda(
        &mut self,
        lambda_form: Value,
        chunk: &mut BytecodeChunk,
        scope: &mut CompilerScope,
    ) -> Result<(), ControlSignal> {
        let tail = self.heap.cdr(lambda_form).unwrap_or(Value::NIL);
        let items = self
            .heap
            .list_to_vec(tail)
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, lambda_form))?;
        if items.is_empty() {
            return Err(self.make_error("COMPILE-BAILOUT", "Malformed lambda", lambda_form));
        }
        let params = self.parse_lambda_list(items[0])?;
        if !params.optional.is_empty()
            || params.rest.is_some()
            || !params.keys.is_empty()
            || !params
                .required
                .iter()
                .all(|p| matches!(p, ParamPattern::Symbol(_)))
        {
            return Err(self.make_error(
                "COMPILE-BAILOUT",
                "Lambda stays in Tier-0 AST",
                lambda_form,
            ));
        }
        let bound: Vec<SymbolId> = params
            .required
            .iter()
            .filter_map(|p| match p {
                ParamPattern::Symbol(s) => Some(*s),
                ParamPattern::Destructure(_) => None,
            })
            .collect();
        for &body_form in &items[1..] {
            if form_captures_outer_local(
                body_form,
                &scope.locals,
                &scope.captured_env_vars,
                &bound,
                &self.heap,
            ) {
                return Err(self.make_error(
                    "COMPILE-BAILOUT",
                    "Capturing lambda stays in Tier-0 AST",
                    lambda_form,
                ));
            }
        }
        let empty_env = LexicalEnv::new();
        let closure_val = self.make_closure(None, tail, &empty_env)?;
        if let Some((0, c_idx)) = closure_val.as_function() {
            let _ = self.compile_closure_idx(c_idx as usize);
        }
        let c = chunk.add_const(closure_val);
        chunk.emit(Op::Const(c));
        scope.stack_depth += 1;
        Ok(())
    }

    fn compile_expr(
        &mut self,
        raw_form: Value,
        chunk: &mut BytecodeChunk,
        scope: &mut CompilerScope,
        macro_env: &mut LexicalEnv,
    ) -> Result<(), ControlSignal> {
        // Expand macros first!
        let form = self.macroexpand(raw_form, macro_env)?;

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
                if sym.0 == 0 {
                    chunk.emit(Op::Nil);
                    scope.stack_depth += 1;
                } else if sym.0 == 1 {
                    chunk.emit(Op::True);
                    scope.stack_depth += 1;
                } else if self.heap.symbols.get(sym).is_constant {
                    let v = self.heap.symbols.get(sym).value;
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
                    return Err(self.make_error(
                        "COMPILE-BAILOUT",
                        "Non-symbol call head stays in Tier-0 AST",
                        form,
                    ));
                };
                let sym = SymbolId(head_raw);
                let compile_op = classify_compile_op(self.heap.symbols.name(sym));

                match compile_op {
                    CompileOp::Quote => {
                        let c = chunk.add_const(items.get(1).copied().unwrap_or(Value::NIL));
                        chunk.emit(Op::Const(c));
                        scope.stack_depth += 1;
                    }
                    CompileOp::Progn => {
                        self.compile_sequence(&items[1..], chunk, scope, macro_env)?;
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
                                let jmp_end = chunk.emit(Op::JumpIfTruthy(0));
                                end_jumps.push(jmp_end);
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
                        let end_pc = chunk.code.len() as u32;
                        for j in end_jumps {
                            chunk.code[j] = match chunk.code[j] {
                                Op::JumpIfTruthy(_) => Op::JumpIfTruthy(end_pc),
                                _ => Op::Jump(end_pc),
                            };
                        }
                        scope.stack_depth = base_depth + 1;
                    }
                    CompileOp::And => {
                        let args = &items[1..];
                        if args.is_empty() {
                            chunk.emit(Op::True);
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
                            let done_pc = chunk.code.len() as u32;
                            chunk.code[jmp_done] = Op::Jump(done_pc);
                            scope.stack_depth = base_depth + 1;
                        }
                    }
                    CompileOp::Or => {
                        let args = &items[1..];
                        if args.is_empty() {
                            chunk.emit(Op::Nil);
                            scope.stack_depth += 1;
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
                            let done_pc = chunk.code.len() as u32;
                            for j in win_jumps {
                                chunk.code[j] = Op::JumpIfTruthy(done_pc);
                            }
                            scope.stack_depth = base_depth + 1;
                        }
                    }
                    CompileOp::Prog1 => {
                        if items.len() < 2 {
                            chunk.emit(Op::Nil);
                            scope.stack_depth += 1;
                        } else {
                            let base_depth = scope.stack_depth;
                            self.compile_expr(items[1], chunk, scope, macro_env)?;
                            for &rest in &items[2..] {
                                self.compile_expr(rest, chunk, scope, macro_env)?;
                                chunk.emit(Op::Pop);
                                scope.stack_depth -= 1;
                            }
                            scope.stack_depth = base_depth + 1;
                        }
                    }
                    CompileOp::Setq | CompileOp::Setf => {
                        if items.len() == 1 {
                            chunk.emit(Op::Nil);
                            scope.stack_depth += 1;
                        } else {
                            if (items.len() - 1) % 2 != 0 {
                                return Err(self.make_error(
                                    "COMPILE-BAILOUT",
                                    "Odd SETQ/SETF pairs stay in Tier-0 AST",
                                    form,
                                ));
                            }
                            for &place in items[1..].iter().step_by(2) {
                                if place.as_symbol_raw().is_none() {
                                    return Err(self.make_error(
                                        "COMPILE-BAILOUT",
                                        "Complex SETF place stays in Tier-0 AST",
                                        form,
                                    ));
                                }
                            }
                            for (idx, pair) in items[1..].as_chunks::<2>().0.iter().enumerate() {
                                if idx > 0 {
                                    chunk.emit(Op::Pop);
                                    scope.stack_depth -= 1;
                                }
                                let target_sym = SymbolId(pair[0].as_symbol_raw().unwrap());
                                self.compile_expr(pair[1], chunk, scope, macro_env)?;
                                self.emit_store_var(target_sym, chunk, scope)?;
                            }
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
                        let Some(target_raw) = items[1].as_symbol_raw() else {
                            return Err(self.make_error(
                                "COMPILE-BAILOUT",
                                "Complex INCF/DECF place stays in Tier-0 AST",
                                form,
                            ));
                        };
                        let target_sym = SymbolId(target_raw);
                        self.emit_load_var(target_sym, chunk, scope)?;
                        if items.len() == 3 {
                            self.compile_expr(items[2], chunk, scope, macro_env)?;
                        } else {
                            let one = chunk.add_const(Value::from_fixnum(1));
                            chunk.emit(Op::Const(one));
                            scope.stack_depth += 1;
                        }
                        chunk.emit(if compile_op == CompileOp::Incf {
                            Op::Add2
                        } else {
                            Op::Sub2
                        });
                        scope.stack_depth -= 1;
                        self.emit_store_var(target_sym, chunk, scope)?;
                    }
                    CompileOp::Push => {
                        if items.len() != 3 {
                            return Err(self.make_error(
                                "COMPILE-BAILOUT",
                                "PUSH arity stays in Tier-0 AST",
                                form,
                            ));
                        }
                        let Some(target_raw) = items[2].as_symbol_raw() else {
                            return Err(self.make_error(
                                "COMPILE-BAILOUT",
                                "Complex PUSH place stays in Tier-0 AST",
                                form,
                            ));
                        };
                        let target_sym = SymbolId(target_raw);
                        self.compile_expr(items[1], chunk, scope, macro_env)?;
                        self.emit_load_var(target_sym, chunk, scope)?;
                        chunk.emit(Op::Cons);
                        scope.stack_depth -= 1;
                        self.emit_store_var(target_sym, chunk, scope)?;
                    }
                    CompileOp::Pop => {
                        if items.len() != 2 {
                            return Err(self.make_error(
                                "COMPILE-BAILOUT",
                                "POP arity stays in Tier-0 AST",
                                form,
                            ));
                        }
                        let Some(target_raw) = items[1].as_symbol_raw() else {
                            return Err(self.make_error(
                                "COMPILE-BAILOUT",
                                "Complex POP place stays in Tier-0 AST",
                                form,
                            ));
                        };
                        let target_sym = SymbolId(target_raw);
                        self.emit_load_var(target_sym, chunk, scope)?;
                        chunk.emit(Op::Dup);
                        chunk.emit(Op::Cdr);
                        self.emit_store_var(target_sym, chunk, scope)?;
                        chunk.emit(Op::Pop);
                        chunk.emit(Op::Car);
                    }
                    CompileOp::Let | CompileOp::LetStar => {
                        let is_star = compile_op == CompileOp::LetStar;
                        let bindings = self
                            .heap
                            .list_to_vec(items[1])
                            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
                        let saved_locals_len = scope.locals.len();
                        let saved_depth = scope.stack_depth;

                        if is_star {
                            for b in bindings {
                                let (var_sym, init_expr) = self.parse_let_binding(b, form)?;
                                if self.heap.symbols.get(var_sym).is_special {
                                    return Err(self.make_error(
                                        "COMPILE-BAILOUT",
                                        "Special binding stays in Tier-0 AST",
                                        form,
                                    ));
                                }
                                self.compile_expr(init_expr, chunk, scope, macro_env)?;
                                let slot = scope.stack_depth - 1;
                                scope.locals.push((var_sym, slot));
                            }
                        } else {
                            let mut vars = Vec::with_capacity(bindings.len());
                            for b in bindings {
                                let (var_sym, init_expr) = self.parse_let_binding(b, form)?;
                                if self.heap.symbols.get(var_sym).is_special {
                                    return Err(self.make_error(
                                        "COMPILE-BAILOUT",
                                        "Special binding stays in Tier-0 AST",
                                        form,
                                    ));
                                }
                                self.compile_expr(init_expr, chunk, scope, macro_env)?;
                                let slot = scope.stack_depth - 1;
                                vars.push((var_sym, slot));
                            }
                            scope.locals.extend(vars);
                        }

                        self.compile_sequence(&items[2..], chunk, scope, macro_env)?;
                        scope.locals.truncate(saved_locals_len);
                        chunk.emit(Op::TrimLocals(saved_depth));
                        scope.stack_depth = saved_depth + 1;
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
                        let mut var_syms = Vec::with_capacity(var_vals.len());
                        for &v in &var_vals {
                            let Some(sr) = v.as_symbol_raw() else {
                                return Err(self.make_error(
                                    "COMPILE-BAILOUT",
                                    "Non-symbol MVB var stays in Tier-0 AST",
                                    form,
                                ));
                            };
                            let sym_v = SymbolId(sr);
                            if self.heap.symbols.get(sym_v).is_special {
                                return Err(self.make_error(
                                    "COMPILE-BAILOUT",
                                    "Special MVB var stays in Tier-0 AST",
                                    form,
                                ));
                            }
                            var_syms.push(sym_v);
                        }
                        let saved_locals_len = scope.locals.len();
                        let saved_depth = scope.stack_depth;
                        self.compile_expr(items[2], chunk, scope, macro_env)?;
                        chunk.emit(Op::BindMultipleValues(var_syms.len() as u16));
                        scope.stack_depth = saved_depth;
                        for vs in var_syms {
                            scope.push_param(vs);
                        }
                        self.compile_sequence(&items[3..], chunk, scope, macro_env)?;
                        scope.locals.truncate(saved_locals_len);
                        chunk.emit(Op::TrimLocals(saved_depth));
                        scope.stack_depth = saved_depth + 1;
                    }
                    CompileOp::Block => {
                        let block_sym = SymbolId(items[1].as_symbol_raw().unwrap_or(0));
                        let saved_depth = scope.stack_depth;
                        scope.blocks.push((block_sym, Vec::new(), saved_depth));
                        self.compile_sequence(&items[2..], chunk, scope, macro_env)?;
                        let (_, exit_jumps, _) = scope.blocks.pop().unwrap();
                        let end_pc = chunk.code.len() as u32;
                        for jmp_idx in exit_jumps {
                            chunk.code[jmp_idx] = Op::Jump(end_pc);
                        }
                        scope.stack_depth = saved_depth + 1;
                    }
                    CompileOp::ReturnFrom => {
                        let saved_depth = scope.stack_depth;
                        let block_sym = SymbolId(items[1].as_symbol_raw().unwrap_or(0));
                        if let Some(&val_expr) = items.get(2) {
                            self.compile_expr(val_expr, chunk, scope, macro_env)?;
                        } else {
                            chunk.emit(Op::Nil);
                            scope.stack_depth += 1;
                        }
                        if let Some((_, jumps, target_depth)) =
                            scope.blocks.iter_mut().rev().find(|b| b.0 == block_sym)
                        {
                            let td = *target_depth;
                            chunk.emit(Op::TrimLocals(td));
                            let jmp = chunk.emit(Op::Jump(0));
                            jumps.push(jmp);
                            scope.stack_depth = saved_depth + 1;
                        } else {
                            return Err(self.make_error(
                                "CONTROL-ERROR",
                                "Unknown BLOCK in RETURN-FROM",
                                form,
                            ));
                        }
                    }
                    CompileOp::Tagbody => {
                        let saved_tags_len = scope.tagbody_tags.len();
                        let cur_depth = scope.stack_depth;
                        // Pre-register all labels in this tagbody
                        for &item in &items[1..] {
                            if item.is_symbol() || item.is_fixnum() {
                                scope.tagbody_tags.push((item, None, Vec::new(), cur_depth));
                            }
                        }
                        for &item in &items[1..] {
                            if item.is_symbol() || item.is_fixnum() {
                                let label_pc = chunk.code.len() as u32;
                                if let Some(entry) =
                                    scope.tagbody_tags.iter_mut().rev().find(|t| t.0 == item)
                                {
                                    entry.1 = Some(label_pc);
                                    for pending_jmp in entry.2.drain(..) {
                                        chunk.code[pending_jmp] = Op::Jump(label_pc);
                                    }
                                }
                            } else {
                                self.compile_expr(item, chunk, scope, macro_env)?;
                                chunk.emit(Op::Pop);
                                scope.stack_depth = cur_depth;
                            }
                        }
                        scope.tagbody_tags.truncate(saved_tags_len);
                        chunk.emit(Op::Nil);
                        scope.stack_depth = cur_depth + 1;
                    }
                    CompileOp::Go => {
                        let saved_depth = scope.stack_depth;
                        let tag_val = items[1];
                        if let Some((_, target_pc_opt, pending, depth)) =
                            scope.tagbody_tags.iter_mut().rev().find(|t| t.0 == tag_val)
                        {
                            let d = *depth;
                            chunk.emit(Op::Truncate(d));
                            if let Some(target_pc) = *target_pc_opt {
                                chunk.emit(Op::Jump(target_pc));
                            } else {
                                let jmp = chunk.emit(Op::Jump(0));
                                pending.push(jmp);
                            }
                            // Unreachable dummy push so static stack-depth balance holds across branches
                            chunk.emit(Op::Nil);
                            scope.stack_depth = saved_depth + 1;
                        } else {
                            return Err(self.make_error("CONTROL-ERROR", "Unknown GO tag", form));
                        }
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
                        let fn_sym = SymbolId(res.as_symbol_raw().unwrap());
                        let fn_val = self.heap.symbols.get(fn_sym).function;
                        if let Some((0, c_idx)) = fn_val.as_function() {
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
                            chunk.emit(Op::GetGlobalFn(SymbolId(fn_raw)));
                            scope.stack_depth += 1;
                        } else {
                            self.compile_noncapturing_lambda(items[1], chunk, scope)?;
                        }
                    }
                    CompileOp::Lambda => {
                        self.compile_noncapturing_lambda(form, chunk, scope)?;
                    }
                    CompileOp::WithMutex => {
                        if items.len() < 2 {
                            chunk.emit(Op::Nil);
                            scope.stack_depth += 1;
                        } else {
                            let spec = self
                                .heap
                                .list_to_vec(items[1])
                                .map_err(|m| self.make_error("PROGRAM-ERROR", &m, items[1]))?;
                            if let Some(&mutex_expr) = spec.first() {
                                self.compile_expr(mutex_expr, chunk, scope, macro_env)?;
                                chunk.emit(Op::Pop);
                                scope.stack_depth -= 1;
                            }
                            self.compile_sequence(&items[2..], chunk, scope, macro_env)?;
                        }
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
                    CompileOp::Car if items.len() == 2 => {
                        self.compile_expr(items[1], chunk, scope, macro_env)?;
                        chunk.emit(Op::Car);
                    }
                    CompileOp::Cdr if items.len() == 2 => {
                        self.compile_expr(items[1], chunk, scope, macro_env)?;
                        chunk.emit(Op::Cdr);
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
                        for &arg in &items[1..] {
                            self.compile_expr(arg, chunk, scope, macro_env)?;
                        }
                        chunk.emit(Op::CallGlobal {
                            sym,
                            argc: (items.len() - 1) as u8,
                        });
                        scope.stack_depth = base_depth + 1;
                    }
                }
                Ok(())
            }
            Tag::Unbound => Err(self.make_error("UNBOUND-VALUE", "Unbound value", form)),
        }
    }

    fn compile_sequence(
        &mut self,
        forms: &[Value],
        chunk: &mut BytecodeChunk,
        scope: &mut CompilerScope,
        macro_env: &mut LexicalEnv,
    ) -> Result<(), ControlSignal> {
        if forms.is_empty() {
            chunk.emit(Op::Nil);
            scope.stack_depth += 1;
            return Ok(());
        }
        for (i, &f) in forms.iter().enumerate() {
            self.compile_expr(f, chunk, scope, macro_env)?;
            if i + 1 < forms.len() {
                chunk.emit(Op::Pop);
                scope.stack_depth -= 1;
            }
        }
        Ok(())
    }

    /// Execute a compiled `BytecodeChunk` reference on the flat register/stack VM loop.
    pub fn exec_bytecode(
        &mut self,
        chunk: &BytecodeChunk,
        initial_args: &[Value],
    ) -> Result<Value, ControlSignal> {
        self.exec_bytecode_inner(Some(chunk), None, initial_args)
    }

    /// Execute `self.bytecode_chunks[bc_idx]` with zero `BytecodeChunk` cloning.
    pub fn exec_bytecode_idx(
        &mut self,
        bc_idx: u32,
        initial_args: &[Value],
    ) -> Result<Value, ControlSignal> {
        self.exec_bytecode_inner(None, Some(bc_idx), initial_args)
    }

    #[inline(always)]
    fn clear_stale_mv(&mut self) {
        if !self.multiple_values.is_empty() {
            self.multiple_values.clear();
        }
    }

    fn exec_bytecode_inner(
        &mut self,
        root_chunk: Option<&BytecodeChunk>,
        init_slot: Option<u32>,
        initial_args: &[Value],
    ) -> Result<Value, ControlSignal> {
        let (mut stack, mut frames) = self
            .bc_stack_pool
            .pop()
            .unwrap_or_else(|| (Vec::with_capacity(128), Vec::with_capacity(32)));
        stack.clear();
        frames.clear();
        stack.extend_from_slice(initial_args);
        let res = self.exec_bytecode_loop(root_chunk, init_slot, &mut stack, &mut frames);
        stack.clear();
        frames.clear();
        if self.bc_stack_pool.len() < 16 {
            self.bc_stack_pool.push((stack, frames));
        }
        res
    }

    fn exec_bytecode_loop(
        &mut self,
        root_chunk: Option<&BytecodeChunk>,
        init_slot: Option<u32>,
        stack: &mut Vec<Value>,
        frames: &mut Vec<crate::BcFrame>,
    ) -> Result<Value, ControlSignal> {
        let mut cur_slot: Option<u32> = init_slot;
        let mut frame_base: usize = 0;
        let mut pc: usize = 0;

        loop {
            if self.fuel_remaining.is_some() {
                self.tick_fuel(Value::NIL)?;
            }
            let (op, self_sym) = match cur_slot {
                None => {
                    let c = root_chunk.expect("root chunk present when cur_slot is None");
                    (c.code[pc], c.name)
                }
                Some(idx) => {
                    let c = &self.bytecode_chunks[idx as usize];
                    (c.code[pc], c.name)
                }
            };
            pc += 1;
            match op {
                Op::Const(idx) => {
                    let val = match cur_slot {
                        None => root_chunk.unwrap().consts[idx as usize],
                        Some(bi) => self.bytecode_chunks[bi as usize].consts[idx as usize],
                    };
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
                    stack[frame_base + slot as usize] = val;
                }
                Op::GetGlobal(sym) => {
                    let v = self.heap.symbols.get(sym).value;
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
                    self.heap.symbols.get_mut(sym).value = val;
                }
                Op::GetGlobalFn(sym) => {
                    let fn_val = self.heap.symbols.get(sym).function;
                    if fn_val == Value::UNBOUND {
                        return Err(self.make_error(
                            "UNDEFINED-FUNCTION",
                            &format!("The function {} is undefined.", self.heap.symbols.name(sym)),
                            Value::from_symbol_raw(sym.0),
                        ));
                    }
                    stack.push(fn_val);
                }
                Op::Jump(target) => {
                    pc = target as usize;
                }
                Op::JumpIfNil(target) => {
                    let cond = stack.pop().unwrap_or(Value::NIL);
                    if cond.is_nil() {
                        pc = target as usize;
                    }
                }
                Op::JumpIfTruthy(target) => {
                    let cond = stack.pop().unwrap_or(Value::NIL);
                    if cond.is_truthy() {
                        pc = target as usize;
                    }
                }
                Op::Add2 => {
                    self.clear_stale_mv();
                    let b = stack.pop().unwrap();
                    let a = stack.pop().unwrap();
                    if let Some(fast) = a.add_fixnum_fast(b) {
                        stack.push(fast);
                    } else {
                        let res = self.num_add(a, b)?;
                        stack.push(res);
                    }
                }
                Op::Sub2 => {
                    self.clear_stale_mv();
                    let b = stack.pop().unwrap();
                    let a = stack.pop().unwrap();
                    if let Some(fast) = a.sub_fixnum_fast(b) {
                        stack.push(fast);
                    } else {
                        let res = self.num_sub(a, b)?;
                        stack.push(res);
                    }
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
                Op::NumEq2 => {
                    self.clear_stale_mv();
                    let b = stack.pop().unwrap();
                    let a = stack.pop().unwrap();
                    let eq = if a == b {
                        true
                    } else {
                        self.num_cmp(a, b)
                            .is_ok_and(|ord| ord == std::cmp::Ordering::Equal)
                    };
                    stack.push(if eq { Value::T } else { Value::NIL });
                }
                Op::Lt2 => {
                    self.clear_stale_mv();
                    let b = stack.pop().unwrap();
                    let a = stack.pop().unwrap();
                    let lt = if let (Some(fa), Some(fb)) = (a.as_fixnum(), b.as_fixnum()) {
                        fa < fb
                    } else {
                        self.num_cmp(a, b)? < std::cmp::Ordering::Equal
                    };
                    stack.push(if lt { Value::T } else { Value::NIL });
                }
                Op::Gt2 => {
                    self.clear_stale_mv();
                    let b = stack.pop().unwrap();
                    let a = stack.pop().unwrap();
                    let gt = if let (Some(fa), Some(fb)) = (a.as_fixnum(), b.as_fixnum()) {
                        fa > fb
                    } else {
                        self.num_cmp(a, b)? > std::cmp::Ordering::Equal
                    };
                    stack.push(if gt { Value::T } else { Value::NIL });
                }
                Op::Le2 => {
                    self.clear_stale_mv();
                    let b = stack.pop().unwrap();
                    let a = stack.pop().unwrap();
                    let le = if let (Some(fa), Some(fb)) = (a.as_fixnum(), b.as_fixnum()) {
                        fa <= fb
                    } else {
                        self.num_cmp(a, b)? <= std::cmp::Ordering::Equal
                    };
                    stack.push(if le { Value::T } else { Value::NIL });
                }
                Op::Ge2 => {
                    self.clear_stale_mv();
                    let b = stack.pop().unwrap();
                    let a = stack.pop().unwrap();
                    let ge = if let (Some(fa), Some(fb)) = (a.as_fixnum(), b.as_fixnum()) {
                        fa >= fb
                    } else {
                        self.num_cmp(a, b)? >= std::cmp::Ordering::Equal
                    };
                    stack.push(if ge { Value::T } else { Value::NIL });
                }
                Op::Eq2 => {
                    self.clear_stale_mv();
                    let b = stack.pop().unwrap();
                    let a = stack.pop().unwrap();
                    stack.push(if a == b { Value::T } else { Value::NIL });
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
                Op::CallGlobal { sym, argc } => {
                    if self_sym == Some(sym) {
                        // Zero-allocation fast path for recursive bytecode calls!
                        frames.push((cur_slot, pc, frame_base));
                        frame_base = stack.len() - argc as usize;
                        pc = 0;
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
                        if let Some((kind, idx)) = fn_val.as_function() {
                            match kind {
                                1 => {
                                    // Zero-allocation native builtin call via stack slice!
                                    self.clear_stale_mv();
                                    let (_, f) = self.builtins[idx as usize];
                                    let res = f(self, &stack[start..])?;
                                    stack.truncate(start);
                                    stack.push(res);
                                    continue;
                                }
                                2 => {
                                    // Zero-allocation cross-function bytecode call!
                                    if self.bytecode_chunks[idx as usize].arity != argc as u16 {
                                        return Err(self.make_error(
                                            "PROGRAM-ERROR",
                                            &format!(
                                                "Expected {} arguments, got {}",
                                                self.bytecode_chunks[idx as usize].arity, argc
                                            ),
                                            Value::from_symbol_raw(sym.0),
                                        ));
                                    }
                                    frames.push((cur_slot, pc, frame_base));
                                    cur_slot = Some(idx);
                                    frame_base = start;
                                    pc = 0;
                                    continue;
                                }
                                0 => {
                                    let c_idx = idx as usize;
                                    if let Some(bc_idx) = self.closures[c_idx].compiled_bc {
                                        if self.bytecode_chunks[bc_idx as usize].arity
                                            == argc as u16
                                        {
                                            frames.push((cur_slot, pc, frame_base));
                                            cur_slot = Some(bc_idx);
                                            frame_base = start;
                                            pc = 0;
                                            continue;
                                        }
                                    } else if self.evaluator_mode()
                                        != crate::EvaluatorMode::Interpret
                                    {
                                        self.closures[c_idx].call_count += 1;
                                        if self.closures[c_idx].call_count == 1
                                            && let Ok(Some(bc_idx)) =
                                                self.compile_closure_idx(c_idx)
                                            && self.bytecode_chunks[bc_idx as usize].arity
                                                == argc as u16
                                        {
                                            frames.push((cur_slot, pc, frame_base));
                                            cur_slot = Some(bc_idx);
                                            frame_base = start;
                                            pc = 0;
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
                            let res =
                                self.apply_function(fn_val, &buf[..argc as usize], &mut env)?;
                            stack.push(res);
                        } else {
                            let call_args: Vec<Value> = stack.drain(start..).collect();
                            let mut env = LexicalEnv::new();
                            let res = self.apply_function(fn_val, &call_args, &mut env)?;
                            stack.push(res);
                        }
                    }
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
                    let ret_val = stack.pop().unwrap_or(Value::NIL);
                    stack.truncate(frame_base);
                    if let Some((ret_slot, ret_pc, caller_base)) = frames.pop() {
                        stack.push(ret_val);
                        cur_slot = ret_slot;
                        pc = ret_pc;
                        frame_base = caller_base;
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
            || !closure.params.optional.is_empty()
            || closure.params.rest.is_some()
            || !closure.params.keys.is_empty()
            || !closure
                .params
                .required
                .iter()
                .all(|p| matches!(p, ParamPattern::Symbol(_)))
        {
            return Ok(None);
        }

        let mut fn_chunk = BytecodeChunk {
            name: closure.name,
            arity: closure.params.required.len() as u16,
            code: Vec::new(),
            consts: Vec::new(),
        };
        let mut fn_scope = CompilerScope::new();
        for sym in closure.env.var_syms() {
            if !self.heap.symbols.get(sym).is_special && !fn_scope.captured_env_vars.contains(&sym)
            {
                fn_scope.captured_env_vars.push(sym);
            }
        }
        for pat in &closure.params.required {
            if let ParamPattern::Symbol(s) = pat {
                if self.heap.symbols.get(*s).is_special {
                    return Ok(None);
                }
                fn_scope.push_param(*s);
            }
        }
        if let Some(fn_sym) = closure.name {
            fn_scope
                .blocks
                .push((fn_sym, Vec::new(), fn_scope.stack_depth));
        }
        let mut macro_env = closure.env.clone();
        match self.compile_sequence(&closure.body, &mut fn_chunk, &mut fn_scope, &mut macro_env) {
            Ok(()) => {}
            Err(ControlSignal::Condition(ref rep)) if rep.condition_type == "COMPILE-BAILOUT" => {
                return Ok(None);
            }
            Err(other) => return Err(other),
        }
        if closure.name.is_some() {
            let (_, exit_jumps, _) = fn_scope.blocks.pop().unwrap();
            let end_pc = fn_chunk.code.len() as u32;
            for j in exit_jumps {
                fn_chunk.code[j] = Op::Jump(end_pc);
            }
        }
        fn_chunk.emit(Op::Return);

        let bc_idx = self.bytecode_chunks.len() as u32;
        self.bytecode_chunks.push(fn_chunk);
        self.closures[c_idx].compiled_bc = Some(bc_idx);
        if let Some(fn_sym) = closure.name
            && self.heap.symbols.get(fn_sym).function == Value::from_function(0, c_idx as u32)
        {
            self.heap.symbols.get_mut(fn_sym).function = Value::from_function(2, bc_idx);
        }
        Ok(Some(bc_idx))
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
        out
    }
}

#[allow(dead_code)]
fn _unused_hashmap_check(_: HashMap<u32, u32>) {}
