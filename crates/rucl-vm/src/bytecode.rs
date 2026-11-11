//! Tier-1 Bytecode Compiler & Fast Stack/Register VM (`crates/rucl-vm/src/bytecode.rs`).
//!
//! Compiles macro-expanded Common Lisp forms (`quote`, `if`, `progn`, `let`, `let*`,
//! `setq`, `tagbody`, `go`, `block`, `return-from`, `defun`, arithmetic, and function calls)
//! into a flat `Vec<Op>` instruction stream with constant pool & fast fixnum intrinsics.

use crate::{ControlSignal, LexicalEnv, ParamPattern, Vm};
use rucl_core::{SymbolId, Tag, Value};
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
    /// Unconditional jump to instruction `target_pc`.
    Jump(u32),
    /// Pop top of stack; if `NIL`, jump to `target_pc`.
    JumpIfNil(u32),
    /// Specialized 2-arg intrinsics (execute in 1–2 CPU cycles without argument vector alloc!).
    Add2,
    Sub2,
    Mul2,
    NumEq2,
    Le2,
    Ge2,
    Cons,
    Car,
    Cdr,
    /// Call global function `SymbolId` with `argc` arguments on the stack.
    CallGlobal {
        sym: SymbolId,
        argc: u8,
    },
    /// Return top of stack from current bytecode chunk.
    Return,
    /// Adjust stack pointer to `frame_base + keep_locals` (used when exiting `let` or `go` jumps).
    TrimLocals(u16),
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
    locals: Vec<SymbolId>,
    /// Active `(tagbody ...)` labels -> `(label_val, target_pc_opt, pending_jumps, locals_depth)`
    tagbody_tags: Vec<(Value, Option<u32>, Vec<usize>, u16)>,
    /// Active `(block name ...)` -> `(block_sym, pending_exit_jumps, locals_depth)`
    blocks: Vec<(SymbolId, Vec<usize>, u16)>,
}

impl CompilerScope {
    fn new() -> Self {
        Self {
            locals: Vec::new(),
            tagbody_tags: Vec::new(),
            blocks: Vec::new(),
        }
    }

    fn resolve_local(&self, sym: SymbolId) -> Option<u16> {
        self.locals
            .iter()
            .rposition(|&s| s == sym)
            .map(|i| i as u16)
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
                Ok(())
            }
            Tag::Symbol => {
                let sym = SymbolId(form.as_symbol_raw().unwrap());
                if sym.0 == 0 {
                    chunk.emit(Op::Nil);
                } else if sym.0 == 1 {
                    chunk.emit(Op::True);
                } else if self.heap.symbols.get(sym).is_constant {
                    let v = self.heap.symbols.get(sym).value;
                    let c = chunk.add_const(v);
                    chunk.emit(Op::Const(c));
                } else if !self.heap.symbols.get(sym).is_special
                    && let Some(slot) = scope.resolve_local(sym)
                {
                    chunk.emit(Op::GetLocal(slot));
                } else {
                    chunk.emit(Op::GetGlobal(sym));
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
                    return Ok(());
                }
                let Some(head_raw) = items[0].as_symbol_raw() else {
                    // Fallback to evaluator for complex lambda forms in car position
                    let val = self.eval(form, macro_env)?;
                    let c = chunk.add_const(val);
                    chunk.emit(Op::Const(c));
                    return Ok(());
                };
                let sym = SymbolId(head_raw);
                let op_name = self.heap.symbols.name(sym).to_string();

                match op_name.as_str() {
                    "QUOTE" => {
                        let c = chunk.add_const(items.get(1).copied().unwrap_or(Value::NIL));
                        chunk.emit(Op::Const(c));
                    }
                    "PROGN" | "LOCALLY" => {
                        self.compile_sequence(&items[1..], chunk, scope, macro_env)?;
                    }
                    "IF" => {
                        self.compile_expr(items[1], chunk, scope, macro_env)?;
                        let jmp_else = chunk.emit(Op::JumpIfNil(0));
                        self.compile_expr(items[2], chunk, scope, macro_env)?;
                        let jmp_end = chunk.emit(Op::Jump(0));
                        let else_pc = chunk.code.len() as u32;
                        chunk.code[jmp_else] = Op::JumpIfNil(else_pc);
                        if let Some(&else_form) = items.get(3) {
                            self.compile_expr(else_form, chunk, scope, macro_env)?;
                        } else {
                            chunk.emit(Op::Nil);
                        }
                        let end_pc = chunk.code.len() as u32;
                        chunk.code[jmp_end] = Op::Jump(end_pc);
                    }
                    "SETQ" => {
                        if items.len() < 3 {
                            chunk.emit(Op::Nil);
                        } else {
                            for pair in items[1..].as_chunks::<2>().0 {
                                let target_sym = SymbolId(pair[0].as_symbol_raw().unwrap_or(0));
                                self.compile_expr(pair[1], chunk, scope, macro_env)?;
                                if !self.heap.symbols.get(target_sym).is_special
                                    && let Some(slot) = scope.resolve_local(target_sym)
                                {
                                    chunk.emit(Op::SetLocal(slot));
                                } else {
                                    chunk.emit(Op::SetGlobal(target_sym));
                                }
                            }
                        }
                    }
                    "LET" | "LET*" => {
                        let is_star = op_name == "LET*";
                        let bindings = self
                            .heap
                            .list_to_vec(items[1])
                            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
                        let saved_locals_len = scope.locals.len();

                        if is_star {
                            for b in bindings {
                                let (var_sym, init_expr) = self.parse_let_binding(b, form)?;
                                self.compile_expr(init_expr, chunk, scope, macro_env)?;
                                scope.locals.push(var_sym);
                            }
                        } else {
                            let mut vars = Vec::with_capacity(bindings.len());
                            for b in bindings {
                                let (var_sym, init_expr) = self.parse_let_binding(b, form)?;
                                self.compile_expr(init_expr, chunk, scope, macro_env)?;
                                vars.push(var_sym);
                            }
                            scope.locals.extend(vars);
                        }

                        self.compile_sequence(&items[2..], chunk, scope, macro_env)?;
                        scope.locals.truncate(saved_locals_len);
                        chunk.emit(Op::TrimLocals(saved_locals_len as u16));
                    }
                    "BLOCK" => {
                        let block_sym = SymbolId(items[1].as_symbol_raw().unwrap_or(0));
                        let saved_locals = scope.locals.len() as u16;
                        scope.blocks.push((block_sym, Vec::new(), saved_locals));
                        self.compile_sequence(&items[2..], chunk, scope, macro_env)?;
                        let (_, exit_jumps, _) = scope.blocks.pop().unwrap();
                        let end_pc = chunk.code.len() as u32;
                        for jmp_idx in exit_jumps {
                            chunk.code[jmp_idx] = Op::Jump(end_pc);
                        }
                    }
                    "RETURN-FROM" => {
                        let block_sym = SymbolId(items[1].as_symbol_raw().unwrap_or(0));
                        if let Some(&val_expr) = items.get(2) {
                            self.compile_expr(val_expr, chunk, scope, macro_env)?;
                        } else {
                            chunk.emit(Op::Nil);
                        }
                        if let Some((_, jumps, target_depth)) =
                            scope.blocks.iter_mut().rev().find(|b| b.0 == block_sym)
                        {
                            let td = *target_depth;
                            chunk.emit(Op::TrimLocals(td));
                            let jmp = chunk.emit(Op::Jump(0));
                            jumps.push(jmp);
                        } else {
                            return Err(self.make_error(
                                "CONTROL-ERROR",
                                "Unknown BLOCK in RETURN-FROM",
                                form,
                            ));
                        }
                    }
                    "TAGBODY" => {
                        let saved_tags_len = scope.tagbody_tags.len();
                        let cur_depth = scope.locals.len() as u16;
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
                            }
                        }
                        scope.tagbody_tags.truncate(saved_tags_len);
                        chunk.emit(Op::Nil);
                    }
                    "GO" => {
                        let tag_val = items[1];
                        if let Some((_, target_pc_opt, pending, depth)) =
                            scope.tagbody_tags.iter_mut().rev().find(|t| t.0 == tag_val)
                        {
                            let d = *depth;
                            chunk.emit(Op::TrimLocals(d));
                            if let Some(target_pc) = *target_pc_opt {
                                chunk.emit(Op::Jump(target_pc));
                            } else {
                                let jmp = chunk.emit(Op::Jump(0));
                                pending.push(jmp);
                            }
                            // Dummy push so expression stack height stays balanced
                            chunk.emit(Op::Nil);
                        } else {
                            return Err(self.make_error("CONTROL-ERROR", "Unknown GO tag", form));
                        }
                    }
                    "DEFUN" => {
                        // Also register the function in the VM and compile its body to bytecode if simple!
                        let tail = self.heap.cdr(form).unwrap_or(Value::NIL);
                        let res = self.eval_defun(tail, macro_env, form)?;
                        let fn_sym = SymbolId(res.as_symbol_raw().unwrap());
                        let fn_val = self.heap.symbols.get(fn_sym).function;
                        if let Some((0, c_idx)) = fn_val.as_function() {
                            let closure = self.closures[c_idx as usize].clone();
                            if closure.params.optional.is_empty()
                                && closure.params.rest.is_none()
                                && closure.params.keys.is_empty()
                                && closure
                                    .params
                                    .required
                                    .iter()
                                    .all(|p| matches!(p, ParamPattern::Symbol(_)))
                            {
                                let mut fn_chunk = BytecodeChunk {
                                    name: Some(fn_sym),
                                    arity: closure.params.required.len() as u16,
                                    code: Vec::new(),
                                    consts: Vec::new(),
                                };
                                let mut fn_scope = CompilerScope::new();
                                for pat in &closure.params.required {
                                    if let ParamPattern::Symbol(s) = pat {
                                        fn_scope.locals.push(*s);
                                    }
                                }
                                fn_scope.blocks.push((
                                    fn_sym,
                                    Vec::new(),
                                    fn_scope.locals.len() as u16,
                                ));
                                self.compile_sequence(
                                    &closure.body,
                                    &mut fn_chunk,
                                    &mut fn_scope,
                                    macro_env,
                                )?;
                                let (_, exit_jumps, _) = fn_scope.blocks.pop().unwrap();
                                let end_pc = fn_chunk.code.len() as u32;
                                for j in exit_jumps {
                                    fn_chunk.code[j] = Op::Jump(end_pc);
                                }
                                fn_chunk.emit(Op::Return);
                                let bc_idx = self.bytecode_chunks.len() as u32;
                                self.bytecode_chunks.push(fn_chunk);
                                self.heap.symbols.get_mut(fn_sym).function =
                                    Value::from_function(2, bc_idx);
                            }
                        }
                        let c = chunk.add_const(res);
                        chunk.emit(Op::Const(c));
                    }
                    // Fast 2-argument hardware intrinsics!
                    "+" if items.len() == 3 => {
                        self.compile_expr(items[1], chunk, scope, macro_env)?;
                        self.compile_expr(items[2], chunk, scope, macro_env)?;
                        chunk.emit(Op::Add2);
                    }
                    "-" if items.len() == 3 => {
                        self.compile_expr(items[1], chunk, scope, macro_env)?;
                        self.compile_expr(items[2], chunk, scope, macro_env)?;
                        chunk.emit(Op::Sub2);
                    }
                    "*" if items.len() == 3 => {
                        self.compile_expr(items[1], chunk, scope, macro_env)?;
                        self.compile_expr(items[2], chunk, scope, macro_env)?;
                        chunk.emit(Op::Mul2);
                    }
                    "1+" if items.len() == 2 => {
                        self.compile_expr(items[1], chunk, scope, macro_env)?;
                        let one = chunk.add_const(Value::from_fixnum(1));
                        chunk.emit(Op::Const(one));
                        chunk.emit(Op::Add2);
                    }
                    "1-" if items.len() == 2 => {
                        self.compile_expr(items[1], chunk, scope, macro_env)?;
                        let one = chunk.add_const(Value::from_fixnum(1));
                        chunk.emit(Op::Const(one));
                        chunk.emit(Op::Sub2);
                    }
                    "=" if items.len() == 3 => {
                        self.compile_expr(items[1], chunk, scope, macro_env)?;
                        self.compile_expr(items[2], chunk, scope, macro_env)?;
                        chunk.emit(Op::NumEq2);
                    }
                    "<=" if items.len() == 3 => {
                        self.compile_expr(items[1], chunk, scope, macro_env)?;
                        self.compile_expr(items[2], chunk, scope, macro_env)?;
                        chunk.emit(Op::Le2);
                    }
                    ">=" if items.len() == 3 => {
                        self.compile_expr(items[1], chunk, scope, macro_env)?;
                        self.compile_expr(items[2], chunk, scope, macro_env)?;
                        chunk.emit(Op::Ge2);
                    }
                    "CONS" if items.len() == 3 => {
                        self.compile_expr(items[1], chunk, scope, macro_env)?;
                        self.compile_expr(items[2], chunk, scope, macro_env)?;
                        chunk.emit(Op::Cons);
                    }
                    "CAR" if items.len() == 2 => {
                        self.compile_expr(items[1], chunk, scope, macro_env)?;
                        chunk.emit(Op::Car);
                    }
                    "CDR" if items.len() == 2 => {
                        self.compile_expr(items[1], chunk, scope, macro_env)?;
                        chunk.emit(Op::Cdr);
                    }
                    "LOOP"
                    | "DO"
                    | "DO*"
                    | "SETF"
                    | "INCF"
                    | "DECF"
                    | "PUSH"
                    | "POP"
                    | "FLET"
                    | "LABELS"
                    | "MACROLET"
                    | "SYMBOL-MACROLET"
                    | "LAMBDA"
                    | "FUNCTION"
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
                    | "MULTIPLE-VALUE-BIND"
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
                    | "WITH-MUTEX"
                    | "WITH-RECURSIVE-LOCK"
                    | "DEFPACKAGE"
                    | "IN-PACKAGE"
                    | "PROGV"
                    | "PROG2"
                    | "PSETQ"
                    | "PSETF"
                    | "ROTATEF"
                    | "SHIFTF" => {
                        return Err(self.make_error(
                            "COMPILE-BAILOUT",
                            "Form stays in Tier-0 AST",
                            form,
                        ));
                    }
                    _ => {
                        for &arg in &items[1..] {
                            self.compile_expr(arg, chunk, scope, macro_env)?;
                        }
                        chunk.emit(Op::CallGlobal {
                            sym,
                            argc: (items.len() - 1) as u8,
                        });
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
            return Ok(());
        }
        for (i, &f) in forms.iter().enumerate() {
            self.compile_expr(f, chunk, scope, macro_env)?;
            if i + 1 < forms.len() {
                chunk.emit(Op::Pop);
            }
        }
        Ok(())
    }

    /// Execute a compiled `BytecodeChunk` on the flat register/stack VM loop!
    pub fn exec_bytecode(
        &mut self,
        chunk: &BytecodeChunk,
        initial_args: &[Value],
    ) -> Result<Value, ControlSignal> {
        let mut stack: Vec<Value> = Vec::with_capacity(256);
        stack.extend_from_slice(initial_args);
        let mut frames: Vec<(usize, usize)> = Vec::with_capacity(64);
        let mut frame_base: usize = 0;
        let mut pc: usize = 0;
        let code = &chunk.code;
        let consts = &chunk.consts;
        let self_sym = chunk.name;

        loop {
            if self.fuel_remaining.is_some() {
                self.tick_fuel(Value::NIL)?;
            }
            let op = code[pc];
            pc += 1;
            match op {
                Op::Const(idx) => stack.push(consts[idx as usize]),
                Op::Nil => stack.push(Value::NIL),
                Op::True => stack.push(Value::T),
                Op::Pop => {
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
                Op::Jump(target) => {
                    pc = target as usize;
                }
                Op::JumpIfNil(target) => {
                    let cond = stack.pop().unwrap_or(Value::NIL);
                    if cond.is_nil() {
                        pc = target as usize;
                    }
                }
                Op::Add2 => {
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
                Op::Le2 => {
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
                    let b = stack.pop().unwrap();
                    let a = stack.pop().unwrap();
                    let ge = if let (Some(fa), Some(fb)) = (a.as_fixnum(), b.as_fixnum()) {
                        fa >= fb
                    } else {
                        self.num_cmp(a, b)? >= std::cmp::Ordering::Equal
                    };
                    stack.push(if ge { Value::T } else { Value::NIL });
                }
                Op::Cons => {
                    let b = stack.pop().unwrap();
                    let a = stack.pop().unwrap();
                    stack.push(self.heap.cons(a, b));
                }
                Op::Car => {
                    let a = stack.pop().unwrap();
                    let v = self
                        .heap
                        .car(a)
                        .map_err(|m| self.make_error("TYPE-ERROR", &m, a))?;
                    stack.push(v);
                }
                Op::Cdr => {
                    let a = stack.pop().unwrap();
                    let v = self
                        .heap
                        .cdr(a)
                        .map_err(|m| self.make_error("TYPE-ERROR", &m, a))?;
                    stack.push(v);
                }
                Op::CallGlobal { sym, argc } => {
                    if self_sym == Some(sym) {
                        // Zero-allocation fast path for recursive bytecode calls!
                        frames.push((pc, frame_base));
                        frame_base = stack.len() - argc as usize;
                        pc = 0;
                    } else {
                        let start = stack.len() - argc as usize;
                        let call_args: Vec<Value> = stack.drain(start..).collect();
                        let fn_val = self.heap.symbols.get(sym).function;
                        if let Some((2, bc_idx)) = fn_val.as_function() {
                            let callee_chunk = self.bytecode_chunks[bc_idx as usize].clone();
                            let res = self.exec_bytecode(&callee_chunk, &call_args)?;
                            stack.push(res);
                        } else {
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
                Op::Return => {
                    let ret_val = stack.pop().unwrap_or(Value::NIL);
                    stack.truncate(frame_base);
                    if let Some((ret_pc, caller_base)) = frames.pop() {
                        stack.push(ret_val);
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
        if !closure.env.is_empty()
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
        for pat in &closure.params.required {
            if let ParamPattern::Symbol(s) = pat {
                fn_scope.locals.push(*s);
            }
        }
        if let Some(fn_sym) = closure.name {
            fn_scope
                .blocks
                .push((fn_sym, Vec::new(), fn_scope.locals.len() as u16));
        }
        let mut macro_env = closure.env.clone();
        self.compile_sequence(&closure.body, &mut fn_chunk, &mut fn_scope, &mut macro_env)?;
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
