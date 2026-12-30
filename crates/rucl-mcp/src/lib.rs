//! `rucl-mcp`: Standards-Compliant JSON-RPC 2.0 Model Context Protocol (MCP) Server,
//! Time-Travel Debugging Engine Interface, Complete `VmSnapshot` World Branching,
//! Byte-Span-Preserving S-Expression Patcher (`patch_sexp`), Live-VM `rucll` Linter,
//! Interactive Error Debug Sessions, and Type-Directed Contract Micro-Fuzzer.

pub mod schemas;

use rucl_core::{Heap, SymbolId, Value};
use rucl_reader::Reader;
use rucl_vm::{
    ConditionReport, DEBUG_FLAG_ON_ERROR, DebugAction, DebugRestartInfo, DebuggerFrontend,
    LexicalEnv, ParamPattern, SourceSpan, Vm, VmSnapshot,
};
use rucll::{Rucll, RucllDiagnostic};
use serde_json::{Value as JsonValue, json};
use std::cell::RefCell;
use std::collections::HashMap;
use std::io::{self, BufRead, Read, Write};
use std::rc::Rc;

const PROTOCOL_VERSION: &str = "2024-11-05";

/// Result of running the Micro-Fuzzing Contract Verifier on a Common Lisp function.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FuzzReport {
    pub function_name: String,
    pub arity: usize,
    pub total_cases: usize,
    pub passed_cases: usize,
    pub counterexample: Option<(Vec<String>, ConditionReport)>,
}

impl FuzzReport {
    pub fn is_clean(&self) -> bool {
        self.counterexample.is_none()
    }

    pub fn to_json_value(&self) -> JsonValue {
        if let Some((inputs, cond)) = &self.counterexample {
            let cond_val: JsonValue =
                serde_json::from_str(&cond.to_json()).unwrap_or_else(|_| json!(cond.message));
            json!({
                "status": "COUNTEREXAMPLE_FOUND",
                "function": self.function_name,
                "arity": self.arity,
                "total_cases": self.total_cases,
                "passed_cases": self.passed_cases,
                "failing_inputs": format!("({})", inputs.join(" ")),
                "inputs": inputs,
                "condition": cond_val
            })
        } else {
            json!({
                "status": "VERIFIED",
                "function": self.function_name,
                "arity": self.arity,
                "total_cases": self.total_cases,
                "passed_cases": self.passed_cases
            })
        }
    }

    pub fn to_json(&self) -> String {
        self.to_json_value().to_string()
    }
}

/// GC-safe formatted frame captured at an unhandled condition site.
#[derive(Clone, Debug)]
pub struct RecordedFrame {
    pub index: usize,
    pub fn_name: String,
    pub tier: String,
    pub args: Vec<String>,
    pub locals: Vec<(String, String)>,
    pub span: Option<SourceSpan>,
    pub snippet: Option<String>,
}

impl RecordedFrame {
    fn to_json(&self) -> JsonValue {
        let locals_json: Vec<JsonValue> = self
            .locals
            .iter()
            .map(|(n, v)| json!({ "name": n, "value": v }))
            .collect();
        json!({
            "index": self.index,
            "fn_name": self.fn_name,
            "tier": self.tier,
            "args": self.args,
            "locals": locals_json,
            "span": self.span.map(|s| json!({ "line": s.line, "col": s.col, "start": s.start, "end": s.end })),
            "snippet": self.snippet
        })
    }
}

/// GC-safe restart descriptor captured at an error site.
#[derive(Clone, Debug)]
pub struct RecordedRestart {
    pub index: usize,
    pub name: String,
    pub report: String,
}

impl RecordedRestart {
    fn to_json(&self) -> JsonValue {
        json!({
            "index": self.index,
            "name": self.name,
            "report": self.report
        })
    }
}

#[derive(Clone)]
struct CapturedDebugState {
    condition_type: String,
    message: String,
    form: String,
    frames: Vec<RecordedFrame>,
    restarts: Vec<RecordedRestart>,
    error_snapshot: VmSnapshot,
}

struct CaptureDebuggerFrontend {
    captured: Rc<RefCell<Option<CapturedDebugState>>>,
}

impl DebuggerFrontend for CaptureDebuggerFrontend {
    fn on_debug_entry(
        &self,
        vm: &mut Vm,
        _level: u32,
        condition: &ConditionReport,
        restarts: &[DebugRestartInfo],
    ) -> DebugAction {
        if self.captured.borrow().is_none() {
            let live_frames = vm.debug_backtrace(false);
            let frames = live_frames
                .into_iter()
                .map(|f| {
                    let args = f.args.iter().map(|&a| vm.heap.prin1(a)).collect();
                    let locals = f
                        .locals
                        .iter()
                        .map(|lv| (lv.name.clone(), vm.heap.prin1(lv.value)))
                        .collect();
                    RecordedFrame {
                        index: f.index,
                        fn_name: f.fn_name,
                        tier: f.tier.to_string(),
                        args,
                        locals,
                        span: f.span,
                        snippet: f.snippet,
                    }
                })
                .collect();
            let rec_restarts = restarts
                .iter()
                .map(|r| RecordedRestart {
                    index: r.index,
                    name: r.name.clone(),
                    report: r.report.clone(),
                })
                .collect();
            let err_snap = vm.snapshot_vm();
            *self.captured.borrow_mut() = Some(CapturedDebugState {
                condition_type: condition.condition_type.clone(),
                message: condition.message.clone(),
                form: condition.form.clone(),
                frames,
                restarts: rec_restarts,
                error_snapshot: err_snap,
            });
        }
        DebugAction::Abort { target_level: 0 }
    }
}

/// Saved interactive debug session allowing non-blocking MCP inspection and restart recovery.
#[derive(Clone)]
pub struct RecordedDebugSession {
    pub session_id: String,
    pub source_code: String,
    pub condition_type: String,
    pub message: String,
    pub form: String,
    pub frames: Vec<RecordedFrame>,
    pub restarts: Vec<RecordedRestart>,
    pub pre_eval_snapshot: VmSnapshot,
    pub error_snapshot: VmSnapshot,
}

impl RecordedDebugSession {
    fn summary_json(&self) -> JsonValue {
        json!({
            "session_id": self.session_id,
            "condition": {
                "type": self.condition_type,
                "message": self.message,
                "form": self.form
            },
            "frames": self.frames.iter().map(RecordedFrame::to_json).collect::<Vec<_>>(),
            "restarts": self.restarts.iter().map(RecordedRestart::to_json).collect::<Vec<_>>()
        })
    }
}

/// The RUCL AI-Agent MCP 2.0 Engine wrapping a live `Vm`.
pub struct McpServer {
    pub vm: Vm,
    pub debug_sessions: HashMap<String, RecordedDebugSession>,
    pub latest_session_id: Option<String>,
    next_session_id: u64,
}

impl Default for McpServer {
    fn default() -> Self {
        Self::new()
    }
}

impl McpServer {
    pub fn new() -> Self {
        Self::from_vm(Vm::new())
    }

    pub fn from_vm(vm: Vm) -> Self {
        Self {
            vm,
            debug_sessions: HashMap::new(),
            latest_session_id: None,
            next_session_id: 1,
        }
    }

    // -------------------------------------------------------------------------
    // Core Execution & Speculative World Tools
    // -------------------------------------------------------------------------

    pub fn eval_form_value(
        &mut self,
        code: &str,
        max_steps: u64,
        commit: bool,
        capture_debug_session: bool,
    ) -> JsonValue {
        self.vm.stdout_capture.clear();
        if !capture_debug_session {
            return match self.vm.eval_sandboxed(code, max_steps, commit) {
                Ok(val) => json!({
                    "status": "OK",
                    "result": self.vm.heap.prin1(val),
                    "multiple_values": self.vm.multiple_values.iter().map(|&v| self.vm.heap.prin1(v)).collect::<Vec<_>>(),
                    "stdout": self.vm.stdout_capture,
                    "nursery_cells": self.vm.heap.conses.nursery_len()
                }),
                Err(cond) => {
                    let cval: JsonValue =
                        serde_json::from_str(&cond.to_json()).unwrap_or_else(|_| json!(cond.message));
                    json!({
                        "status": "ERROR",
                        "condition": cval,
                        "message": cond.message,
                        "stdout": self.vm.stdout_capture
                    })
                }
            };
        }

        let pre_snap = self.vm.snapshot_vm();
        let captured = Rc::new(RefCell::new(None));
        let fe = Rc::new(CaptureDebuggerFrontend {
            captured: Rc::clone(&captured),
        });

        let prev_fe = self.vm.debugger_frontend.clone();
        let prev_flags = self.vm.debug_flags;
        let prev_fuel = self.vm.fuel_remaining;

        self.vm.fuel_remaining = Some(max_steps);
        self.vm.set_debugger_frontend(Some(fe), true);
        let res = self.vm.eval_str(code);

        self.vm.fuel_remaining = prev_fuel;
        self.vm.debugger_frontend = prev_fe;
        self.vm.debug_flags = prev_flags;

        match res {
            Ok(val) => {
                let res_str = self.vm.heap.prin1(val);
                let mvs: Vec<String> = self
                    .vm
                    .multiple_values
                    .iter()
                    .map(|&v| self.vm.heap.prin1(v))
                    .collect();
                let stdout = self.vm.stdout_capture.clone();
                let nursery_cells = self.vm.heap.conses.nursery_len();
                if !commit {
                    self.vm.restore_vm_snapshot(&pre_snap);
                }
                json!({
                    "status": "OK",
                    "result": res_str,
                    "multiple_values": mvs,
                    "stdout": stdout,
                    "nursery_cells": nursery_cells
                })
            }
            Err(sig) => {
                let stdout = self.vm.stdout_capture.clone();
                self.vm.restore_vm_snapshot(&pre_snap);
                if let Some(cap) = captured.borrow_mut().take() {
                    let sid = format!("dbg-{}", self.next_session_id);
                    self.next_session_id += 1;
                    let session = RecordedDebugSession {
                        session_id: sid.clone(),
                        source_code: code.to_string(),
                        condition_type: cap.condition_type.clone(),
                        message: cap.message.clone(),
                        form: cap.form.clone(),
                        frames: cap.frames,
                        restarts: cap.restarts,
                        pre_eval_snapshot: pre_snap,
                        error_snapshot: cap.error_snapshot,
                    };
                    let frames_json: Vec<JsonValue> =
                        session.frames.iter().map(RecordedFrame::to_json).collect();
                    let restarts_json: Vec<JsonValue> = session
                        .restarts
                        .iter()
                        .map(RecordedRestart::to_json)
                        .collect();
                    self.latest_session_id = Some(sid.clone());
                    self.debug_sessions.insert(sid.clone(), session);
                    json!({
                        "status": "ERROR",
                        "debug_session_id": sid,
                        "condition": {
                            "type": cap.condition_type,
                            "message": cap.message,
                            "form": cap.form
                        },
                        "frames": frames_json,
                        "restarts": restarts_json,
                        "stdout": stdout
                    })
                } else {
                    json!({
                        "status": "ERROR",
                        "condition": { "type": "ERROR", "message": sig.to_string() },
                        "message": sig.to_string(),
                        "stdout": stdout
                    })
                }
            }
        }
    }

    /// Legacy string wrapper kept for existing callers/tests.
    pub fn tool_eval_form(&mut self, code: &str, max_steps: u64, commit: bool) -> String {
        self.eval_form_value(code, max_steps, commit, false)
            .to_string()
    }

    pub fn tool_fork_world(&mut self, snapshot_id: &str) -> String {
        self.vm.fork_world(snapshot_id);
        json!({
            "status": "FORKED",
            "snapshot_id": snapshot_id,
            "active_snapshots": self.vm.timeline_state.vm_snapshots.len()
        })
        .to_string()
    }

    pub fn tool_rollback_world(&mut self, snapshot_id: &str) -> String {
        match self.vm.rollback_world(snapshot_id) {
            Ok(()) => json!({
                "status": "ROLLED_BACK",
                "snapshot_id": snapshot_id
            })
            .to_string(),
            Err(e) => json!({
                "status": "ERROR",
                "message": e
            })
            .to_string(),
        }
    }

    fn world_diff_to_json(diff: &rucl_vm::VmWorldDiff) -> JsonValue {
        json!({
            "changed_globals": diff.changed_globals.iter().map(|g| {
                json!({ "name": g.name, "old_val": g.old_val, "new_val": g.new_val })
            }).collect::<Vec<_>>(),
            "changed_functions": diff.changed_functions,
            "changed_classes": diff.changed_classes,
            "changed_macros": diff.changed_macros,
            "stdout_delta": diff.stdout_delta,
            "cons_delta": diff.cons_delta,
            "vector_delta": diff.vector_delta,
            "hash_table_delta": diff.hash_table_delta,
            "instance_delta": diff.instance_delta
        })
    }

    // -------------------------------------------------------------------------
    // Time-Travel Tools
    // -------------------------------------------------------------------------

    fn cursor_view_to_json(view: &rucl_vm::TimelineCursorView) -> JsonValue {
        json!({
            "current_step": view.current_step,
            "total_steps": view.total_steps,
            "call_stack": view.call_stack,
            "event": view.event.as_ref().map(Self::timeline_event_to_json)
        })
    }

    fn timeline_event_to_json(ev: &rucl_vm::TimelineEvent) -> JsonValue {
        json!({
            "step": ev.step,
            "depth": ev.depth,
            "kind": ev.kind.as_str(),
            "fn_name": ev.fn_name,
            "target": ev.target,
            "old_val": ev.old_val,
            "new_val": ev.new_val
        })
    }

    // -------------------------------------------------------------------------
    // Interactive Recorded Debug Session Tools
    // -------------------------------------------------------------------------

    fn tool_debug_eval_in_frame(
        &mut self,
        session_id: &str,
        frame_index: usize,
        code: &str,
    ) -> JsonValue {
        let Some(session) = self.debug_sessions.get(session_id).cloned() else {
            return json!({ "status": "ERROR", "message": format!("Unknown debug session '{session_id}'") });
        };
        let Some(frame) = session.frames.get(frame_index) else {
            return json!({ "status": "ERROR", "message": format!("Frame index {frame_index} out of bounds") });
        };

        let live_backup = self.vm.snapshot_vm();
        self.vm.restore_vm_snapshot(&session.error_snapshot);
        let prev_flags = self.vm.debug_flags;
        self.vm.debug_flags &= !DEBUG_FLAG_ON_ERROR;

        let mut env = LexicalEnv::new();
        for (name, val_str) in &frame.locals {
            let sym_val = self.vm.heap.symbols.intern(name);
            if let Some(sr) = sym_val.as_symbol_raw() {
                let bound = Reader::read_all(val_str, &mut self.vm.heap)
                    .ok()
                    .and_then(|v| v.into_iter().next())
                    .unwrap_or(Value::NIL);
                env.bind_var(SymbolId(sr), bound);
            }
        }

        let res = self.vm.eval_str_in_env("<mcp-debug-eval>", code, &mut env);
        let out_json = match res {
            Ok(v) => json!({
                "status": "OK",
                "frame_index": frame_index,
                "fn_name": frame.fn_name,
                "result": self.vm.heap.prin1(v)
            }),
            Err(sig) => json!({
                "status": "ERROR",
                "message": sig.to_string()
            }),
        };

        self.vm.debug_flags = prev_flags;
        self.vm.restore_vm_snapshot(&live_backup);
        out_json
    }

    fn tool_debug_invoke_restart(
        &mut self,
        session_id: &str,
        restart_desig: &JsonValue,
        args: &[String],
    ) -> JsonValue {
        let Some(session) = self.debug_sessions.get(session_id).cloned() else {
            return json!({ "status": "ERROR", "message": format!("Unknown debug session '{session_id}'") });
        };

        let restart_name = if let Some(idx) = restart_desig.as_u64() {
            session
                .restarts
                .get(idx as usize)
                .map(|r| r.name.clone())
                .unwrap_or_default()
        } else if let Some(s) = restart_desig.as_str() {
            let trimmed = s.trim();
            if let Ok(idx) = trimmed.parse::<usize>() {
                session
                    .restarts
                    .get(idx)
                    .map_or_else(|| trimmed.to_ascii_uppercase(), |r| r.name.clone())
            } else {
                trimmed.to_ascii_uppercase()
            }
        } else {
            return json!({ "status": "ERROR", "message": "Invalid restart designator" });
        };

        if restart_name.is_empty() {
            return json!({ "status": "ERROR", "message": "Restart not found in debug session" });
        }

        let arg_exprs = args.join(" ");
        let wrapped = format!(
            "(handler-bind ((condition (lambda (c) (declare (ignore c)) (let ((r (find-restart '{restart_name}))) (when r (invoke-restart r {arg_exprs})))))) {})",
            session.source_code
        );

        let live_backup = self.vm.snapshot_vm();
        self.vm.restore_vm_snapshot(&session.pre_eval_snapshot);
        self.vm.stdout_capture.clear();
        let prev_flags = self.vm.debug_flags;
        self.vm.debug_flags &= !DEBUG_FLAG_ON_ERROR;

        let res = self.vm.eval_str(&wrapped);
        self.vm.debug_flags = prev_flags;

        match res {
            Ok(v) => json!({
                "status": "OK",
                "restart": restart_name,
                "result": self.vm.heap.prin1(v),
                "stdout": self.vm.stdout_capture
            }),
            Err(sig) => {
                self.vm.restore_vm_snapshot(&live_backup);
                json!({
                    "status": "ERROR",
                    "restart": restart_name,
                    "message": sig.to_string()
                })
            }
        }
    }

    // -------------------------------------------------------------------------
    // Semantic Code Intelligence, Byte-Span Patching, Live Linter, Contract Fuzzer
    // -------------------------------------------------------------------------

    pub fn macroexpand_value(&mut self, code: &str, once: bool) -> JsonValue {
        let forms = match Reader::read_all(code, &mut self.vm.heap) {
            Ok(f) => f,
            Err(e) => return json!({ "status": "READER_ERROR", "message": e.to_string() }),
        };
        let Some(&first) = forms.first() else {
            return json!({ "status": "OK", "expanded": "NIL" });
        };
        let mut env = LexicalEnv::new();
        let res = if once {
            self.vm.macroexpand_1_step(first, &mut env).map(|(v, _)| v)
        } else {
            self.vm.macroexpand(first, &mut env)
        };
        match res {
            Ok(exp) => json!({ "status": "OK", "expanded": self.vm.heap.prin1(exp) }),
            Err(sig) => json!({ "status": "ERROR", "message": sig.to_string() }),
        }
    }

    pub fn tool_macroexpand(&mut self, code: &str) -> String {
        self.macroexpand_value(code, false).to_string()
    }

    pub fn introspect_symbol_value(&mut self, raw_name: &str) -> JsonValue {
        let sym_val = self.vm.heap.symbols.intern(&raw_name.to_ascii_uppercase());
        let sym = SymbolId(sym_val.as_symbol_raw().unwrap());
        let entry = self.vm.heap.symbols.get(sym).clone();

        let sym_val_raw = self.vm.heap.symbols.val(sym);
        let bound_val = if sym_val_raw == Value::UNBOUND {
            "UNBOUND".to_string()
        } else {
            self.vm.heap.prin1(sym_val_raw)
        };

        let mut fn_kind = "NONE";
        let mut arglist = Vec::new();
        let mut docstring = String::new();

        if let Some((kind, idx)) = entry.function.as_function() {
            match kind {
                0 => {
                    fn_kind = if entry.is_macro { "MACRO" } else { "CLOSURE" };
                    let c = &self.vm.closures[idx as usize];
                    for p in &c.params.required {
                        if let ParamPattern::Symbol(s) = p {
                            arglist.push(self.vm.heap.symbols.name(*s).to_string());
                        }
                    }
                    if let Some(d) = &c.docstring {
                        docstring.clone_from(d);
                    }
                }
                1 => fn_kind = "BUILTIN",
                2 => {
                    fn_kind = "BYTECODE_FUNCTION";
                    let chunk = &self.vm.bytecode_chunks[idx as usize];
                    for i in 0..chunk.arity {
                        arglist.push(format!("ARG{i}"));
                    }
                }
                3 => fn_kind = "GENERIC_FUNCTION",
                _ => fn_kind = "FUNCTION",
            }
        }

        json!({
            "symbol": entry.name,
            "value": bound_val,
            "function_kind": fn_kind,
            "arglist": format!("({})", arglist.join(" ")),
            "is_special": entry.is_special,
            "is_macro": entry.is_macro,
            "docstring": docstring
        })
    }

    pub fn tool_introspect_symbol(&mut self, raw_name: &str) -> String {
        self.introspect_symbol_value(raw_name).to_string()
    }

    fn tool_xref(&mut self, raw_name: &str, kind: &str) -> JsonValue {
        let sym_val = self.vm.heap.symbols.intern(&raw_name.to_ascii_uppercase());
        let sym = SymbolId(sym_val.as_symbol_raw().unwrap());
        let map_syms = |vm: &Vm, ids: Option<&Vec<SymbolId>>| -> Vec<String> {
            ids.map_or_else(Vec::new, |v| {
                v.iter()
                    .map(|&s| vm.heap.symbols.name(s).to_string())
                    .collect()
            })
        };
        let result = match kind {
            "who_calls" => json!(map_syms(&self.vm, self.vm.xref.callers_of.get(&sym))),
            "who_references" => json!(map_syms(&self.vm, self.vm.xref.readers_of.get(&sym))),
            "who_sets" => json!(map_syms(&self.vm, self.vm.xref.writers_of.get(&sym))),
            "who_macroexpands" => json!(map_syms(&self.vm, self.vm.xref.macro_users_of.get(&sym))),
            "find_definition" => {
                let mut found = JsonValue::Null;
                for def_kind in [0u8, 1, 2] {
                    if let Some(sp) = self.vm.xref.def_spans.get(&(def_kind, sym)) {
                        let file = self.vm.source_table.file_name(sp.file_id).to_string();
                        found = json!(format!("{file}:{}:{}", sp.line, sp.col));
                        break;
                    }
                }
                if found.is_null() {
                    found = json!(format!("runtime:{}", self.vm.heap.symbols.name(sym)));
                }
                found
            }
            other => {
                return json!({ "status": "ERROR", "message": format!("Unknown xref kind '{other}'") });
            }
        };
        json!({
            "status": "OK",
            "symbol": self.vm.heap.symbols.name(sym),
            "kind": kind,
            "result": result
        })
    }

    fn tool_disassemble(&mut self, raw_name: &str) -> JsonValue {
        let sym_val = self.vm.heap.symbols.intern(&raw_name.to_ascii_uppercase());
        let sym = SymbolId(sym_val.as_symbol_raw().unwrap());
        let fn_val = self.vm.heap.symbols.get(sym).function;
        if fn_val == Value::UNBOUND {
            return json!({ "status": "ERROR", "message": format!("Undefined function {raw_name}") });
        }
        let bc_opt = match fn_val.as_function() {
            Some((2, bi)) => Some(bi),
            Some((0, ci)) => self.vm.compile_closure_idx(ci as usize).ok().flatten(),
            _ => None,
        };
        if let Some(bi) = bc_opt {
            let chunk = self.vm.bytecode_chunks[bi as usize].clone();
            let dis = self.vm.disassemble_chunk(&chunk);
            json!({ "status": "OK", "symbol": raw_name.to_ascii_uppercase(), "disassembly": dis })
        } else {
            json!({ "status": "OK", "symbol": raw_name.to_ascii_uppercase(), "disassembly": "; Native Builtin / Generic Function" })
        }
    }

    /// Byte-span-preserving structural replacement of a top-level defining form by symbol name.
    /// Preserves all surrounding comments, blank lines, and formatting verbatim!
    pub fn tool_patch_sexp(
        src: &str,
        target_name: &str,
        replacement_form_src: &str,
    ) -> Result<String, String> {
        let mut heap = Heap::new();
        let orig_forms = Reader::read_all_with_spans(src, &mut heap).map_err(|e| e.to_string())?;
        let rep_forms =
            Reader::read_all(replacement_form_src, &mut heap).map_err(|e| e.to_string())?;
        if rep_forms.is_empty() {
            return Err("Replacement form is empty".to_string());
        }

        let target_up = target_name.trim().to_ascii_uppercase();
        let replacement_clean = replacement_form_src.trim();

        for (form, span) in orig_forms {
            if let Ok(items) = heap.list_to_vec(form)
                && items.len() >= 2
                && let Some(op_raw) = items[0].as_symbol_raw()
            {
                let op = heap.symbols.name(SymbolId(op_raw));
                let is_defining = matches!(
                    op,
                    "DEFUN"
                        | "DEFMACRO"
                        | "DEFMETHOD"
                        | "DEFVAR"
                        | "DEFPARAMETER"
                        | "DEFCONSTANT"
                        | "DEFSTRUCT"
                        | "DEFCLASS"
                        | "DEFGENERIC"
                );
                if !is_defining {
                    continue;
                }
                let matched_name = if let Some(name_raw) = items[1].as_symbol_raw() {
                    heap.symbols.name(SymbolId(name_raw)) == target_up
                } else if let Ok(setf_parts) = heap.list_to_vec(items[1])
                    && setf_parts.len() == 2
                    && let Some(s0) = setf_parts[0].as_symbol_raw()
                    && heap.symbols.name(SymbolId(s0)) == "SETF"
                    && let Some(s1) = setf_parts[1].as_symbol_raw()
                {
                    let full = format!("(SETF {})", heap.symbols.name(SymbolId(s1)));
                    full == target_up
                } else {
                    false
                };
                if matched_name {
                    let mut out = String::with_capacity(
                        src.len() - (span.end - span.start) + replacement_clean.len(),
                    );
                    out.push_str(&src[..span.start]);
                    out.push_str(replacement_clean);
                    out.push_str(&src[span.end..]);
                    return Ok(out);
                }
            }
        }

        let mut out = src.to_string();
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(replacement_clean);
        out.push('\n');
        Ok(out)
    }

    fn lookup_vm_callable_arity(&self, op: &str) -> Option<(usize, Option<usize>)> {
        const SPECIAL_FORMS: &[&str] = &[
            "QUOTE",
            "FUNCTION",
            "IF",
            "WHEN",
            "UNLESS",
            "COND",
            "AND",
            "OR",
            "PROGN",
            "PROG1",
            "PROG2",
            "EVAL-WHEN",
            "THE",
            "LOAD-TIME-VALUE",
            "SETQ",
            "SETF",
            "PSETQ",
            "PSETF",
            "INCF",
            "DECF",
            "PUSH",
            "POP",
            "ROTATEF",
            "SHIFTF",
            "LET",
            "LET*",
            "FLET",
            "LABELS",
            "MACROLET",
            "SYMBOL-MACROLET",
            "LAMBDA",
            "DEFUN",
            "DEFMACRO",
            "DEFVAR",
            "DEFPARAMETER",
            "DEFCONSTANT",
            "DEFSTRUCT",
            "DEFCLASS",
            "DEFGENERIC",
            "DEFMETHOD",
            "DEFINE-CONDITION",
            "DEFINE-SETF-EXPANDER",
            "DEFSETF",
            "DEFINE-COMPILER-MACRO",
            "DEFTYPE",
            "DECLAIM",
            "DECLARE",
            "LOCALLY",
            "BLOCK",
            "RETURN",
            "RETURN-FROM",
            "TAGBODY",
            "GO",
            "CATCH",
            "THROW",
            "UNWIND-PROTECT",
            "MULTIPLE-VALUE-CALL",
            "MULTIPLE-VALUE-PROG1",
            "MULTIPLE-VALUE-BIND",
            "MULTIPLE-VALUE-SETQ",
            "MULTIPLE-VALUE-LIST",
            "DESTRUCTURING-BIND",
            "CASE",
            "ECASE",
            "TYPECASE",
            "ETYPECASE",
            "CTYPECASE",
            "HANDLER-CASE",
            "HANDLER-BIND",
            "IGNORE-ERRORS",
            "RESTART-CASE",
            "RESTART-BIND",
            "WITH-SIMPLE-RESTART",
            "WITH-SLOTS",
            "WITH-INPUT-FROM-STRING",
            "WITH-OUTPUT-TO-STRING",
            "WITH-OPEN-FILE",
            "PROGV",
            "LOOP",
            "DO",
            "DO*",
            "DOLIST",
            "DOTIMES",
            "DEFPACKAGE",
            "IN-PACKAGE",
            "ASSERT",
            "DO-SYMBOLS",
            "DO-EXTERNAL-SYMBOLS",
            "DO-ALL-SYMBOLS",
            "WITH-MUTEX",
            "WITH-RECURSIVE-LOCK",
            "TRACE",
            "UNTRACE",
            "STEP",
        ];
        if SPECIAL_FORMS.contains(&op) {
            return Some((0, None));
        }

        let sym_opt = self
            .vm
            .heap
            .symbols
            .find_in(self.vm.heap.symbols.current_pkg, op)
            .or_else(|| self.vm.heap.symbols.find_in(self.vm.heap.symbols.cl_pkg, op));
        let sym = sym_opt?;
        let entry = self.vm.heap.symbols.get(sym);
        if entry.function == Value::UNBOUND {
            return None;
        }
        if entry.is_macro {
            return Some((0, None));
        }
        match entry.function.as_function() {
            Some((0, ci)) => {
                let ll = &self.vm.closures[ci as usize].params;
                let min_a = ll.required.len();
                let max_a = if ll.rest.is_some() || ll.has_keys || !ll.keys.is_empty() {
                    None
                } else {
                    Some(min_a + ll.optional.len())
                };
                Some((min_a, max_a))
            }
            Some((2, bi)) => {
                let ch = &self.vm.bytecode_chunks[bi as usize];
                if let Some(ref ps) = ch.param_spec {
                    let max_a = if ps.has_rest || ps.has_keys {
                        None
                    } else {
                        ps.max_arity.map(usize::from)
                    };
                    Some((usize::from(ps.min_arity), max_a))
                } else {
                    Some((usize::from(ch.arity), Some(usize::from(ch.arity))))
                }
            }
            Some(_) | None => Some((0, None)),
        }
    }

    fn tool_lint_and_fix(&self, code: &str, fix: bool) -> JsonValue {
        let diags_res = Rucll::lint_with_env(code, |op| self.lookup_vm_callable_arity(op));
        match diags_res {
            Ok(diags) => {
                let items: Vec<JsonValue> = diags
                    .iter()
                    .filter_map(|d| serde_json::from_str::<JsonValue>(&d.to_json()).ok())
                    .collect();
                let fixed_code = if fix {
                    Rucll::fix_str(code).ok().map(|(s, _)| s)
                } else {
                    None
                };
                json!({
                    "status": "OK",
                    "diagnostics": items,
                    "fixed_code": fixed_code
                })
            }
            Err(e) => json!({ "status": "ERROR", "message": e }),
        }
    }

    fn candidates_for_arg_type(kind: &str) -> Vec<&'static str> {
        match kind.trim().to_ascii_lowercase().as_str() {
            "integer" | "fixnum" => vec!["0", "1", "-1", "42", "-100000", "100000000000000000000000"],
            "number" | "real" => vec!["0", "1", "-1", "42", "1/3", "0.0", "-0.5"],
            "string" => vec![r#""""#, r#""abc""#, r#""0""#],
            "list" => vec!["nil", "'(1)", "'(1 2 3)"],
            "vector" | "array" => vec!["#()", "#(1 2 3)"],
            _ => vec!["0", "1", "-1", "nil", "t", r#""abc""#, "'(1 2)", "#(1)"],
        }
    }

    pub fn tool_verify_contract(
        &mut self,
        fn_name: &str,
        arg_types: Option<&[String]>,
        property: Option<&str>,
    ) -> Result<FuzzReport, String> {
        let sym_val = self.vm.heap.symbols.intern(&fn_name.to_ascii_uppercase());
        let sym = SymbolId(sym_val.as_symbol_raw().unwrap());
        let fn_val = self.vm.heap.symbols.get(sym).function;

        let arity = match fn_val.as_function() {
            Some((0, idx)) => self.vm.closures[idx as usize].params.required.len(),
            Some((2, idx)) => self.vm.bytecode_chunks[idx as usize].arity as usize,
            _ => return Err(format!("Function `{fn_name}` is not a user-defined function")),
        };

        let mut test_vectors: Vec<Vec<String>> = Vec::new();
        if arity == 0 {
            test_vectors.push(vec![]);
        } else if arity == 1 {
            let pool = arg_types
                .and_then(|t| t.first())
                .map_or_else(|| Self::candidates_for_arg_type("integer"), |s| Self::candidates_for_arg_type(s));
            for x in pool {
                test_vectors.push(vec![x.to_string()]);
            }
        } else {
            let p0 = arg_types
                .and_then(|t| t.first())
                .map_or_else(|| Self::candidates_for_arg_type("integer"), |s| Self::candidates_for_arg_type(s));
            let p1 = arg_types
                .and_then(|t| t.get(1))
                .map_or_else(|| vec!["1", "-1", "42", "0"], |s| Self::candidates_for_arg_type(s));
            for x in p0 {
                for y in &p1 {
                    let mut v = vec![x.to_string(), (*y).to_string()];
                    while v.len() < arity {
                        let extra = arg_types
                            .and_then(|t| t.get(v.len()))
                            .map_or("1", String::as_str);
                        v.push(
                            Self::candidates_for_arg_type(extra)
                                .first()
                                .copied()
                                .unwrap_or("1")
                                .to_string(),
                        );
                    }
                    test_vectors.push(v);
                }
            }
        }

        let total_cases = test_vectors.len();
        let mut passed_cases = 0;
        let upper_fn = fn_name.to_ascii_uppercase();

        for arg_strs in test_vectors {
            let call_expr = if arg_strs.is_empty() {
                format!("({upper_fn})")
            } else {
                format!("({upper_fn} {})", arg_strs.join(" "))
            };
            let full_expr = if let Some(prop) = property {
                format!(
                    "(let ((res {call_expr})) (unless (funcall #'{prop} res) (error \"Contract property {prop} failed on ~S => ~S\" '({args}) res)) res)",
                    args = arg_strs.join(" ")
                )
            } else {
                call_expr
            };
            match self.vm.eval_sandboxed(&full_expr, 25_000, false) {
                Ok(_) => passed_cases += 1,
                Err(cond) => {
                    return Ok(FuzzReport {
                        function_name: upper_fn,
                        arity,
                        total_cases,
                        passed_cases,
                        counterexample: Some((arg_strs, cond)),
                    });
                }
            }
        }

        Ok(FuzzReport {
            function_name: upper_fn,
            arity,
            total_cases,
            passed_cases,
            counterexample: None,
        })
    }

    pub fn tool_fuzz_function(&mut self, fn_name: &str) -> Result<FuzzReport, String> {
        self.tool_verify_contract(fn_name, None, None)
    }

    // -------------------------------------------------------------------------
    // JSON-RPC 2.0 Dispatcher & MCP Protocol Support
    // -------------------------------------------------------------------------

    fn call_tool_by_name(&mut self, name: &str, args: &JsonValue) -> Result<JsonValue, String> {
        match name {
            "eval_form" => {
                let code = args
                    .get("code")
                    .and_then(JsonValue::as_str)
                    .ok_or("Missing `code` string")?;
                let max_steps = args
                    .get("max_steps")
                    .and_then(JsonValue::as_u64)
                    .unwrap_or(500_000);
                let commit = args
                    .get("commit")
                    .and_then(JsonValue::as_bool)
                    .unwrap_or(true);
                let capture = args
                    .get("capture_debug_session")
                    .and_then(JsonValue::as_bool)
                    .unwrap_or(true);
                Ok(self.eval_form_value(code, max_steps, commit, capture))
            }
            "trace_record" => {
                let code = args
                    .get("code")
                    .and_then(JsonValue::as_str)
                    .ok_or("Missing `code` string")?;
                let run = self.vm.record_eval(code);
                Ok(json!({
                    "status": if run.error.is_some() { "ERROR" } else { "OK" },
                    "form": run.form_src,
                    "total_steps": run.total_steps,
                    "cursor_step": run.cursor_step,
                    "result": run.result,
                    "error": run.error,
                    "stdout_delta": run.stdout_delta
                }))
            }
            "timeline_summary" => {
                let Some(sum) = self.vm.timeline_summary() else {
                    return Ok(json!({ "status": "EMPTY", "message": "No timeline recorded" }));
                };
                let limit = args.get("limit").and_then(JsonValue::as_u64).unwrap_or(50) as usize;
                let offset = args.get("offset").and_then(JsonValue::as_u64).unwrap_or(0) as usize;
                let events: Vec<JsonValue> = self
                    .vm
                    .timeline()
                    .map(|tl| {
                        tl.events
                            .iter()
                            .skip(offset)
                            .take(limit)
                            .map(Self::timeline_event_to_json)
                            .collect()
                    })
                    .unwrap_or_default();
                Ok(json!({
                    "status": "OK",
                    "form": sum.form_src,
                    "total_steps": sum.total_steps,
                    "cursor_step": sum.cursor_step,
                    "result": sum.result,
                    "error": sum.error,
                    "keyframe_count": sum.keyframe_count,
                    "call_count": sum.call_count,
                    "var_write_count": sum.var_write_count,
                    "heap_write_count": sum.heap_write_count,
                    "condition_count": sum.condition_count,
                    "events": events
                }))
            }
            "timeline_goto" => {
                let step = args
                    .get("step")
                    .and_then(JsonValue::as_u64)
                    .ok_or("Missing `step` integer")? as usize;
                let view = self.vm.timeline_goto(step)?;
                Ok(Self::cursor_view_to_json(&view))
            }
            "timeline_step_back" => {
                let over = args.get("over").and_then(JsonValue::as_bool).unwrap_or(false);
                let out = args.get("out").and_then(JsonValue::as_bool).unwrap_or(false);
                let view = if out {
                    self.vm.timeline_step_back_out()?
                } else if over {
                    self.vm.timeline_step_back_over()?
                } else {
                    let steps = args.get("steps").and_then(JsonValue::as_u64).unwrap_or(1) as usize;
                    self.vm.timeline_step_back(steps)?
                };
                Ok(Self::cursor_view_to_json(&view))
            }
            "timeline_step_forward" => {
                let over = args.get("over").and_then(JsonValue::as_bool).unwrap_or(false);
                let view = if over {
                    self.vm.timeline_step_forward_over()?
                } else {
                    let steps = args.get("steps").and_then(JsonValue::as_u64).unwrap_or(1) as usize;
                    self.vm.timeline_step_forward(steps)?
                };
                Ok(Self::cursor_view_to_json(&view))
            }
            "timeline_reverse_watch" => {
                let target = args
                    .get("target")
                    .and_then(JsonValue::as_str)
                    .ok_or("Missing `target` string")?;
                let from_step = args
                    .get("from_step")
                    .and_then(JsonValue::as_u64)
                    .map(|n| n as usize);
                let hits = self.vm.timeline_reverse_watch(target, from_step);
                let hits_json: Vec<JsonValue> =
                    hits.iter().map(Self::timeline_event_to_json).collect();
                Ok(json!({
                    "status": "OK",
                    "target": target,
                    "count": hits_json.len(),
                    "hits": hits_json
                }))
            }
            "timeline_fork_and_replay" => {
                let patch = args
                    .get("patch_code")
                    .and_then(JsonValue::as_str)
                    .ok_or("Missing `patch_code` string")?;
                let branch_name = args
                    .get("branch_name")
                    .and_then(JsonValue::as_str)
                    .map(ToString::to_string);
                let replay_code = args
                    .get("replay_code")
                    .and_then(JsonValue::as_str)
                    .map(ToString::to_string);
                let cmp = self
                    .vm
                    .timeline_fork_and_replay(patch, branch_name, replay_code)?;
                Ok(json!({
                    "status": "OK",
                    "branch_id": cmp.branch_id,
                    "original_result": cmp.original_result,
                    "original_error": cmp.original_error,
                    "patched_result": cmp.patched_result,
                    "patched_error": cmp.patched_error,
                    "original_steps": cmp.original_steps,
                    "patched_steps": cmp.patched_steps,
                    "first_divergence_step": cmp.first_divergence_step,
                    "first_divergence_detail": cmp.first_divergence_detail,
                    "world_diff": Self::world_diff_to_json(&cmp.world_diff)
                }))
            }
            "commit_branch" => {
                let bid = args
                    .get("branch_id")
                    .and_then(JsonValue::as_str)
                    .ok_or("Missing `branch_id`")?;
                self.vm.commit_branch(bid)?;
                Ok(json!({ "status": "COMMITTED", "branch_id": bid }))
            }
            "discard_branch" => {
                let bid = args
                    .get("branch_id")
                    .and_then(JsonValue::as_str)
                    .ok_or("Missing `branch_id`")?;
                self.vm.discard_branch(bid)?;
                Ok(json!({ "status": "DISCARDED", "branch_id": bid }))
            }
            "fork_world" => {
                let sid = args
                    .get("snapshot_id")
                    .and_then(JsonValue::as_str)
                    .ok_or("Missing `snapshot_id`")?;
                self.vm.fork_world(sid);
                Ok(json!({
                    "status": "FORKED",
                    "snapshot_id": sid,
                    "active_snapshots": self.vm.timeline_state.vm_snapshots.len()
                }))
            }
            "diff_worlds" => {
                let sid = args
                    .get("snapshot_id")
                    .and_then(JsonValue::as_str)
                    .ok_or("Missing `snapshot_id`")?;
                let diff = self.vm.diff_world(sid)?;
                let mut v = Self::world_diff_to_json(&diff);
                if let Some(obj) = v.as_object_mut() {
                    obj.insert("status".into(), json!("OK"));
                    obj.insert("snapshot_id".into(), json!(sid));
                }
                Ok(v)
            }
            "rollback_world" => {
                let sid = args
                    .get("snapshot_id")
                    .and_then(JsonValue::as_str)
                    .ok_or("Missing `snapshot_id`")?;
                self.vm.rollback_world(sid)?;
                Ok(json!({ "status": "ROLLED_BACK", "snapshot_id": sid }))
            }
            "commit_world" => {
                let sid = args
                    .get("snapshot_id")
                    .and_then(JsonValue::as_str)
                    .ok_or("Missing `snapshot_id`")?;
                self.vm.commit_world(sid)?;
                Ok(json!({ "status": "COMMITTED", "snapshot_id": sid }))
            }
            "debug_backtrace" => {
                let sid = args
                    .get("session_id")
                    .and_then(JsonValue::as_str)
                    .ok_or("Missing `session_id`")?;
                let sess = self
                    .debug_sessions
                    .get(sid)
                    .ok_or_else(|| format!("Unknown debug session '{sid}'"))?;
                Ok(sess.summary_json())
            }
            "debug_frame_locals" => {
                let sid = args
                    .get("session_id")
                    .and_then(JsonValue::as_str)
                    .ok_or("Missing `session_id`")?;
                let frame_idx = args
                    .get("frame_index")
                    .and_then(JsonValue::as_u64)
                    .unwrap_or(0) as usize;
                let sess = self
                    .debug_sessions
                    .get(sid)
                    .ok_or_else(|| format!("Unknown debug session '{sid}'"))?;
                let frame = sess
                    .frames
                    .get(frame_idx)
                    .ok_or_else(|| format!("Frame index {frame_idx} out of bounds"))?;
                Ok(frame.to_json())
            }
            "debug_eval_in_frame" => {
                let sid = args
                    .get("session_id")
                    .and_then(JsonValue::as_str)
                    .ok_or("Missing `session_id`")?;
                let frame_idx = args
                    .get("frame_index")
                    .and_then(JsonValue::as_u64)
                    .unwrap_or(0) as usize;
                let code = args
                    .get("code")
                    .and_then(JsonValue::as_str)
                    .ok_or("Missing `code`")?;
                Ok(self.tool_debug_eval_in_frame(sid, frame_idx, code))
            }
            "debug_invoke_restart" => {
                let sid = args
                    .get("session_id")
                    .and_then(JsonValue::as_str)
                    .ok_or("Missing `session_id`")?;
                let restart = args.get("restart").ok_or("Missing `restart`")?;
                let restart_args: Vec<String> = args
                    .get("args")
                    .and_then(JsonValue::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| {
                                v.as_str()
                                    .map(ToString::to_string)
                                    .or_else(|| Some(v.to_string()))
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                Ok(self.tool_debug_invoke_restart(sid, restart, &restart_args))
            }
            "introspect_symbol" => {
                let sym = args
                    .get("symbol")
                    .and_then(JsonValue::as_str)
                    .ok_or("Missing `symbol`")?;
                Ok(self.introspect_symbol_value(sym))
            }
            "xref" => {
                let sym = args
                    .get("symbol")
                    .and_then(JsonValue::as_str)
                    .ok_or("Missing `symbol`")?;
                let kind = args
                    .get("kind")
                    .and_then(JsonValue::as_str)
                    .unwrap_or("who_calls");
                Ok(self.tool_xref(sym, kind))
            }
            "macroexpand" => {
                let code = args
                    .get("code")
                    .and_then(JsonValue::as_str)
                    .ok_or("Missing `code`")?;
                let once = args.get("once").and_then(JsonValue::as_bool).unwrap_or(false);
                Ok(self.macroexpand_value(code, once))
            }
            "disassemble" => {
                let sym = args
                    .get("symbol")
                    .and_then(JsonValue::as_str)
                    .ok_or("Missing `symbol`")?;
                Ok(self.tool_disassemble(sym))
            }
            "patch_sexp" => {
                let source = args
                    .get("source")
                    .and_then(JsonValue::as_str)
                    .ok_or("Missing `source`")?;
                let target_name = args
                    .get("target_name")
                    .and_then(JsonValue::as_str)
                    .ok_or("Missing `target_name`")?;
                let replacement = args
                    .get("replacement")
                    .and_then(JsonValue::as_str)
                    .ok_or("Missing `replacement`")?;
                let patched = Self::tool_patch_sexp(source, target_name, replacement)?;
                Ok(json!({
                    "status": "OK",
                    "target_name": target_name,
                    "patched_source": patched
                }))
            }
            "lint_and_fix" => {
                let code = args
                    .get("code")
                    .and_then(JsonValue::as_str)
                    .ok_or("Missing `code`")?;
                let fix = args.get("fix").and_then(JsonValue::as_bool).unwrap_or(false);
                Ok(self.tool_lint_and_fix(code, fix))
            }
            "verify_contract" => {
                let fn_name = args
                    .get("function")
                    .and_then(JsonValue::as_str)
                    .ok_or("Missing `function`")?;
                let arg_types: Option<Vec<String>> = args
                    .get("arg_types")
                    .and_then(JsonValue::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| v.as_str().map(ToString::to_string))
                            .collect()
                    });
                let property = args.get("property").and_then(JsonValue::as_str);
                let rep = self.tool_verify_contract(fn_name, arg_types.as_deref(), property)?;
                Ok(rep.to_json_value())
            }
            unknown => Err(format!("Unknown MCP tool `{unknown}`")),
        }
    }

    fn read_resource(&self, uri: &str) -> Result<JsonValue, String> {
        let text = match uri {
            "rucl://image/summary" => json!({
                "packages": self.vm.heap.symbols.list_all_packages().len(),
                "symbols": self.vm.heap.symbols.symbol_count(),
                "classes": self.vm.classes.len(),
                "generics": self.vm.generics.len(),
                "closures": self.vm.closures.len(),
                "bytecode_chunks": self.vm.bytecode_chunks.len(),
                "nursery_cells": self.vm.heap.conses.nursery_len(),
                "old_conses": self.vm.heap.conses.old_len(),
                "active_snapshots": self.vm.timeline_state.vm_snapshots.len()
            })
            .to_string(),
            "rucl://timeline/summary" => {
                if let Some(sum) = self.vm.timeline_summary() {
                    json!({
                        "form": sum.form_src,
                        "total_steps": sum.total_steps,
                        "cursor_step": sum.cursor_step,
                        "result": sum.result,
                        "error": sum.error,
                        "calls": sum.call_count,
                        "var_writes": sum.var_write_count,
                        "heap_writes": sum.heap_write_count,
                        "conditions": sum.condition_count
                    })
                    .to_string()
                } else {
                    json!({ "status": "EMPTY" }).to_string()
                }
            }
            "rucl://debug/session" => {
                if let Some(sid) = &self.latest_session_id
                    && let Some(sess) = self.debug_sessions.get(sid)
                {
                    sess.summary_json().to_string()
                } else {
                    json!({ "status": "NONE" }).to_string()
                }
            }
            _ => return Err(format!("Unknown resource URI `{uri}`")),
        };
        Ok(json!({
            "contents": [{
                "uri": uri,
                "mimeType": "application/json",
                "text": text
            }]
        }))
    }

    /// Handle a single JSON-RPC 2.0 MCP message. Returns `None` for notifications (no `id`).
    pub fn handle_jsonrpc_message(&mut self, msg: &str) -> Option<String> {
        let req: JsonValue = match serde_json::from_str(msg) {
            Ok(v) => v,
            Err(e) => {
                return Some(
                    json!({
                        "jsonrpc": "2.0",
                        "id": JsonValue::Null,
                        "error": { "code": -32700, "message": format!("Parse error: {e}") }
                    })
                    .to_string(),
                );
            }
        };

        let id = req.get("id").cloned();
        let method = req.get("method").and_then(JsonValue::as_str).unwrap_or("");
        let params = req.get("params").cloned().unwrap_or_else(|| json!({}));

        // JSON-RPC notifications (no `id` or `notifications/*`) produce no reply on wire
        if id.is_none() || method.starts_with("notifications/") {
            return None;
        }
        let id_val = id.unwrap();

        let reply = match method {
            "initialize" => Ok(json!({
                "protocolVersion": PROTOCOL_VERSION,
                "capabilities": {
                    "tools": { "listChanged": false },
                    "resources": { "subscribe": false, "listChanged": false }
                },
                "serverInfo": {
                    "name": "rucl-mcp",
                    "version": "0.1.0"
                }
            })),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({ "tools": schemas::mcp_tools_list() })),
            "tools/call" => {
                let tool_name = params
                    .get("name")
                    .and_then(JsonValue::as_str)
                    .unwrap_or("");
                let tool_args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
                match self.call_tool_by_name(tool_name, &tool_args) {
                    Ok(val) => Ok(json!({
                        "content": [{
                            "type": "text",
                            "text": val.to_string()
                        }],
                        "structuredContent": val
                    })),
                    Err(err_msg) => Ok(json!({
                        "isError": true,
                        "content": [{
                            "type": "text",
                            "text": json!({ "status": "ERROR", "message": err_msg }).to_string()
                        }]
                    })),
                }
            }
            "resources/list" => Ok(json!({ "resources": schemas::mcp_resources_list() })),
            "resources/read" => {
                let uri = params.get("uri").and_then(JsonValue::as_str).unwrap_or("");
                self.read_resource(uri).map_err(|m| (-32602_i64, m))
            }
            other => Err((-32601_i64, format!("Method not found: {other}"))),
        };

        let resp = match reply {
            Ok(result) => json!({
                "jsonrpc": "2.0",
                "id": id_val,
                "result": result
            }),
            Err((code, message)) => json!({
                "jsonrpc": "2.0",
                "id": id_val,
                "error": { "code": code, "message": message }
            }),
        };
        Some(resp.to_string())
    }

    /// Unified line/message handler supporting JSON-RPC 2.0 AND legacy text commands
    /// (`EVAL`, `FORK`, `ROLLBACK`, `MACROEXPAND`, `INTROSPECT`, `FUZZ`, `LINT`).
    pub fn handle_request(&mut self, line: &str) -> String {
        let trimmed = line.trim();
        if trimmed.starts_with('{') {
            return self.handle_jsonrpc_message(trimmed).unwrap_or_default();
        }
        if let Some(rest) = trimmed.strip_prefix("EVAL ") {
            self.tool_eval_form(rest, 500_000, true)
        } else if let Some(rest) = trimmed.strip_prefix("FORK ") {
            self.tool_fork_world(rest.trim())
        } else if let Some(rest) = trimmed.strip_prefix("ROLLBACK ") {
            self.tool_rollback_world(rest.trim())
        } else if let Some(rest) = trimmed.strip_prefix("MACROEXPAND ") {
            self.tool_macroexpand(rest)
        } else if let Some(rest) = trimmed.strip_prefix("INTROSPECT ") {
            self.tool_introspect_symbol(rest.trim())
        } else if let Some(rest) = trimmed.strip_prefix("FUZZ ") {
            match self.tool_fuzz_function(rest.trim()) {
                Ok(rep) => rep.to_json(),
                Err(e) => json!({ "status": "ERROR", "message": e }).to_string(),
            }
        } else if let Some(rest) = trimmed.strip_prefix("LINT ") {
            match Rucll::lint_with_env(rest, |op| self.lookup_vm_callable_arity(op)) {
                Ok(diags) => {
                    let items: Vec<String> = diags.iter().map(RucllDiagnostic::to_json).collect();
                    format!(r#"{{"status":"OK","diagnostics":[{}]}}"#, items.join(","))
                }
                Err(e) => json!({ "status": "ERROR", "message": e }).to_string(),
            }
        } else {
            self.tool_eval_form(trimmed, 500_000, true)
        }
    }

    /// Run MCP stdio server loop supporting `Content-Length:` framed JSON-RPC,
    /// newline-delimited JSON-RPC, and legacy line commands.
    pub fn run_stdio_loop(&mut self) {
        let stdin = io::stdin();
        let mut reader = io::BufReader::new(stdin.lock());
        let mut stdout = io::stdout();

        loop {
            let mut line = String::new();
            let Ok(n) = reader.read_line(&mut line) else {
                break;
            };
            if n == 0 {
                break;
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Some(len_str) = trimmed
                .strip_prefix("Content-Length:")
                .or_else(|| trimmed.strip_prefix("content-length:"))
                && let Ok(content_len) = len_str.trim().parse::<usize>()
            {
                // Consume remaining headers until blank line
                loop {
                    let mut hdr = String::new();
                    if reader.read_line(&mut hdr).unwrap_or(0) == 0 || hdr.trim().is_empty() {
                        break;
                    }
                }
                let mut body = vec![0u8; content_len];
                if reader.read_exact(&mut body).is_err() {
                    break;
                }
                if let Ok(json_str) = String::from_utf8(body)
                    && let Some(resp) = self.handle_jsonrpc_message(&json_str)
                {
                    let _ = write!(stdout, "Content-Length: {}\r\n\r\n{resp}", resp.len());
                    let _ = stdout.flush();
                }
                continue;
            }

            if trimmed.starts_with('{') {
                if let Some(resp) = self.handle_jsonrpc_message(trimmed) {
                    let _ = writeln!(stdout, "{resp}");
                    let _ = stdout.flush();
                }
            } else {
                let resp = self.handle_request(trimmed);
                let _ = writeln!(stdout, "{resp}");
                let _ = stdout.flush();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_mcp_tree_of_thought_fork_and_rollback_workflow() {
        let mut mcp = McpServer::new();
        mcp.handle_request("EVAL (defvar *state* :initial)");

        let fork_resp = mcp.handle_request("FORK before-experiment");
        assert!(fork_resp.contains(r#""status":"FORKED""#));

        mcp.handle_request("EVAL (setq *state* :broken)");
        assert!(mcp.handle_request("EVAL *state*").contains(":BROKEN"));

        let rb_resp = mcp.handle_request("ROLLBACK before-experiment");
        assert!(rb_resp.contains(r#""status":"ROLLED_BACK""#));
        assert!(mcp.handle_request("EVAL *state*").contains(":INITIAL"));
    }

    #[test]
    fn test_mcp_auto_fuzzer_catches_hidden_division_by_zero_counterexample() {
        let mut mcp = McpServer::new();
        mcp.handle_request("EVAL (defun risky-div (x) (/ 100 x))");
        mcp.handle_request("EVAL (defun safe-square (x) (* x x))");

        let bad_rep = mcp.tool_fuzz_function("risky-div").unwrap();
        assert!(!bad_rep.is_clean());
        let json = bad_rep.to_json();
        assert!(json.contains(r#""status":"COUNTEREXAMPLE_FOUND""#));
        assert!(json.contains("DIVISION-BY-ZERO"));

        let good_rep = mcp.tool_fuzz_function("safe-square").unwrap();
        assert!(good_rep.is_clean());
        assert!(good_rep.to_json().contains(r#""status":"VERIFIED""#));
    }

    #[test]
    fn test_mcp_structural_sexp_patch_by_symbol_name() {
        let original_file = r#"
            ; Keep this comment
            (defun helper (x) (+ x 1))
            (defun target-fn (a b) (+ a b))
            (defun footer () :done)
        "#;
        let patched = McpServer::tool_patch_sexp(
            original_file,
            "target-fn",
            "(defun target-fn (a b) (* a b 10))",
        )
        .unwrap();

        assert!(patched.contains("; Keep this comment"));
        assert!(patched.contains("(defun helper (x) (+ x 1))"));
        assert!(patched.contains("(defun target-fn (a b) (* a b 10))"));
        assert!(!patched.contains("(defun target-fn (a b) (+ a b))"));
        assert!(patched.contains("(defun footer () :done)"));
    }
}
