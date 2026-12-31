//! Suspended-Stack Interactive Debugger, Frame Inspection, `TRACE`/`UNTRACE`/`STEP`,
//! SLY-style Stickers & Presentations, `DESCRIBE`/`INSPECT`, and `SB-DEBUG`.

use crate::debug_info::SourceSpan;
use crate::{ConditionReport, ControlSignal, LexicalEnv, Vm};
use rucl_core::{SpecializedVector, SymbolId, Tag, Value};
use std::cell::RefCell;
use std::fmt::Write as _;
use std::rc::Rc;
use std::time::Instant;

pub const DEBUG_FLAG_ON_ERROR: u32 = 1 << 0;
pub const DEBUG_FLAG_HOOK: u32 = 1 << 1;
pub const DEBUG_FLAG_TRACE: u32 = 1 << 2;
pub const DEBUG_FLAG_STEP: u32 = 1 << 3;
pub const DEBUG_FLAG_BREAKPOINTS: u32 = 1 << 4;
pub const DEBUG_FLAG_STICKERS: u32 = 1 << 5;
pub const DEBUG_FLAG_RECORD: u32 = 1 << 6;
pub const DEBUG_FLAG_PROFILE: u32 = 1 << 7;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DebugLocalVar {
    pub name: String,
    pub value: Value,
    pub slot: Option<u16>,
    pub is_boxed: bool,
}

#[derive(Clone, Debug)]
pub struct DebugFrameInfo {
    pub index: usize,
    pub frame_id: u64,
    pub fn_name: String,
    pub args: Vec<Value>,
    pub tier: &'static str,
    pub span: Option<SourceSpan>,
    pub snippet: Option<String>,
    pub locals: Vec<DebugLocalVar>,
    pub is_internal: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DebugRestartInfo {
    pub index: usize,
    pub id: u64,
    pub name: String,
    pub report: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DebugAction {
    InvokeRestart {
        index: usize,
        args: Vec<Value>,
    },
    ReturnFromFrame {
        frame_id: u64,
        value: Value,
        multiple_values: Vec<Value>,
    },
    RestartFrame {
        frame_id: u64,
        new_args: Option<Vec<Value>>,
    },
    Continue,
    Abort {
        target_level: u32,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum StepAction {
    StepInto,
    StepOver,
    StepOut,
    #[default]
    Continue,
    Eval(String),
}

#[derive(Clone, Debug, Default)]
pub struct StepState {
    pub active: bool,
    pub mode: StepAction,
    pub depth: usize,
    pub target_depth: usize,
}

pub trait DebuggerFrontend {
    fn on_debug_entry(
        &self,
        vm: &mut Vm,
        level: u32,
        condition: &ConditionReport,
        restarts: &[DebugRestartInfo],
    ) -> DebugAction;

    fn on_step(
        &self,
        _vm: &mut Vm,
        _form: Value,
        _span: Option<SourceSpan>,
        _depth: usize,
    ) -> StepAction {
        StepAction::Continue
    }

    fn on_inspect(&self, _vm: &mut Vm, _val: Value) -> bool {
        false
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InspectField {
    pub index: usize,
    pub label: String,
    pub value: Value,
    pub editable: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InspectObject {
    pub title: String,
    pub type_name: String,
    pub summary: String,
    pub fields: Vec<InspectField>,
}

#[derive(Clone, Debug)]
pub struct TraceConfig {
    pub condition: Option<Value>,
    pub break_cond: Option<Value>,
}

#[derive(Clone, Debug)]
pub struct TraceEvent {
    pub id: u64,
    pub depth: usize,
    pub fn_name: String,
    pub args: Vec<Value>,
    pub values: Option<Vec<Value>>,
    pub duration_ns: u64,
    pub error: Option<String>,
}

#[derive(Clone, Debug)]
pub struct StickerRecord {
    pub id: u64,
    pub label: String,
    pub span: Option<SourceSpan>,
    pub values: Vec<Value>,
    pub hit_count: u64,
}

#[derive(Clone, Debug)]
pub struct Breakpoint {
    pub id: u64,
    pub fn_sym: SymbolId,
    pub condition: Option<Value>,
    pub enabled: bool,
    pub hit_count: u64,
}

#[derive(Clone, Debug)]
pub struct DebugBcStack {
    pub stack: Vec<Value>,
    pub frames: Vec<crate::BcFrame>,
    pub dbg_frames: Vec<(u64, Vec<Value>)>,
    pub cur_slot: Option<u32>,
    pub cur_closure: Option<u32>,
    pub frame_base: usize,
    pub pc: usize,
    pub cur_frame_id: u64,
    pub cur_args: Vec<Value>,
}

#[derive(Clone, Debug)]
pub enum LiveFrame {
    Tier0 {
        frame_id: u64,
        fn_sym: Option<SymbolId>,
        fn_name: String,
        args: Vec<Value>,
        env_vars: Vec<(SymbolId, Rc<RefCell<Value>>)>,
        span: Option<SourceSpan>,
    },
    Tier1Stack {
        stack_idx: usize,
    },
}

fn is_internal_fn_name(name: &str) -> bool {
    name.starts_with("RUCL::")
        || matches!(
            name,
            "ERROR" | "CERROR" | "SIGNAL" | "BREAK" | "INVOKE-DEBUGGER"
        )
}

impl Vm {
    pub fn recompute_debug_flags(&mut self) {
        let mut flags = self.debug_flags & (DEBUG_FLAG_ON_ERROR | DEBUG_FLAG_STICKERS);
        if self.debugger_frontend.is_some() {
            flags |= DEBUG_FLAG_HOOK;
        }
        if !self.traced_functions.is_empty() || !self.traced_setf_functions.is_empty() {
            flags |= DEBUG_FLAG_TRACE;
        }
        if self.step_state.active {
            flags |= DEBUG_FLAG_STEP;
        }
        if self.breakpoints.iter().any(|b| b.enabled) {
            flags |= DEBUG_FLAG_BREAKPOINTS;
        }
        if !self.stickers.is_empty() {
            flags |= DEBUG_FLAG_STICKERS;
        }
        if self.timeline_state.active_recording.is_some() {
            flags |= DEBUG_FLAG_RECORD;
        }
        self.debug_flags = flags;
    }

    pub fn set_debugger_frontend(
        &mut self,
        fe: Option<Rc<dyn DebuggerFrontend>>,
        break_on_error: bool,
    ) {
        self.debugger_frontend = fe;
        if break_on_error {
            self.debug_flags |= DEBUG_FLAG_ON_ERROR;
        } else {
            self.debug_flags &= !DEBUG_FLAG_ON_ERROR;
        }
        self.recompute_debug_flags();
    }

    #[inline]
    pub fn next_frame_id(&mut self) -> u64 {
        let id = self.next_debug_frame_id;
        self.next_debug_frame_id += 1;
        id
    }

    #[inline]
    pub(crate) fn is_traced_or_breakpointed(&self, sym: SymbolId) -> bool {
        (self.debug_flags & (DEBUG_FLAG_TRACE | DEBUG_FLAG_BREAKPOINTS) != 0)
            && (self.traced_functions.contains_key(&sym)
                || self.breakpoints.iter().any(|b| b.enabled && b.fn_sym == sym))
    }

    pub fn push_live_bc_stack(&mut self, st: DebugBcStack) -> usize {
        let idx = self.debug_bc_stacks.len();
        self.debug_bc_stacks.push(st);
        self.live_frames.push(LiveFrame::Tier1Stack { stack_idx: idx });
        idx
    }

    pub fn pop_live_bc_stack(&mut self) -> DebugBcStack {
        let popped = self.live_frames.pop();
        debug_assert!(matches!(popped, Some(LiveFrame::Tier1Stack { .. })));
        self.debug_bc_stacks
            .pop()
            .expect("debug_bc_stacks matched live_frames")
    }

    pub fn record_presentation(&mut self, val: Value) -> usize {
        if let Some(pos) = self.presentations.iter().position(|&v| v == val) {
            return pos + 1;
        }
        self.presentations.push(val);
        self.presentations.len()
    }

    pub fn get_presentation(&self, idx_1based: usize) -> Option<Value> {
        idx_1based
            .checked_sub(1)
            .and_then(|i| self.presentations.get(i).copied())
    }

    pub(crate) fn maybe_debug_condition(
        &mut self,
        mut rep: ConditionReport,
    ) -> Result<Value, ControlSignal> {
        // 1. Check *BREAK-ON-SIGNALS* if handlers have not yet processed this report.
        if !rep.handlers_invoked {
            if self.is_recording() {
                self.record_condition_event(&rep.condition_type, &rep.message);
            }
            let bos_sym = self
                .heap
                .symbols
                .find_in(self.heap.symbols.cl_pkg, "*BREAK-ON-SIGNALS*");
            let bos_val = bos_sym.map_or(Value::NIL, |s| self.heap.symbols.val(s));
            if !bos_val.is_nil()
                && bos_val != Value::UNBOUND
                && self.condition_matches_type(&rep, bos_val).unwrap_or(false)
            {
                let old_bos = bos_val;
                if let Some(sym) = bos_sym {
                    self.heap.symbols.set_val(sym, Value::NIL);
                }
                let res = self.invoke_debugger(rep.clone(), true);
                if let Some(sym) = bos_sym {
                    self.heap.symbols.set_val(sym, old_bos);
                }
                match res {
                    Ok(_) => {}
                    Err(other) => return Err(other),
                }
            }
        }

        // 2. Run dynamic HANDLER-BIND handlers.
        if !rep.handlers_invoked {
            self.invoke_dynamic_handlers(&mut rep, 0)?;
        }

        // 3. If an enclosing HANDLER-CASE / IGNORE-ERRORS handles this condition, let it catch.
        let mut matched_case = false;
        let types = self.active_handler_case_types.clone();
        for ts in types {
            if self.condition_matches_type(&rep, ts).unwrap_or(false) {
                matched_case = true;
                break;
            }
        }
        if matched_case {
            return Err(ControlSignal::Condition(rep));
        }

        // 4. Enter suspended debugger if enabled and a hook/frontend is present.
        let hook_val = self
            .heap
            .symbols
            .find_in(self.heap.symbols.cl_pkg, "*DEBUGGER-HOOK*")
            .map_or(Value::NIL, |s| self.heap.symbols.val(s));
        let has_hook = !hook_val.is_nil() && hook_val != Value::UNBOUND;
        if has_hook || (self.debugger_frontend.is_some() && (self.debug_flags & DEBUG_FLAG_ON_ERROR) != 0)
        {
            return self.invoke_debugger(rep, false);
        }

        Err(ControlSignal::Condition(rep))
    }

    pub fn invoke_debugger(
        &mut self,
        rep: ConditionReport,
        allow_continue: bool,
    ) -> Result<Value, ControlSignal> {
        let cond_val = self.condition_value_for_report(&rep);

        // 1. Respect ANSI *DEBUGGER-HOOK*
        if let Some(hook_sym) = self
            .heap
            .symbols
            .find_in(self.heap.symbols.cl_pkg, "*DEBUGGER-HOOK*")
        {
            let old_hook = self.heap.symbols.val(hook_sym);
            if !old_hook.is_nil() && old_hook != Value::UNBOUND {
                self.heap.symbols.set_val(hook_sym, Value::NIL);
                let mut tmp_env = LexicalEnv::new();
                let hook_res = self.apply_function(old_hook, &[cond_val, old_hook], &mut tmp_env);
                self.heap.symbols.set_val(hook_sym, old_hook);
                match hook_res {
                    Ok(_) => {}
                    Err(e) => return Err(e),
                }
            }
        }

        let Some(frontend) = self.debugger_frontend.clone() else {
            return Err(ControlSignal::Condition(rep));
        };

        // Update SB-DEBUG:*DEBUG-CONDITION*
        let prev_debug_cond = self.sb_debug_cond_sym.map(|s| {
            let old = self.heap.symbols.val(s);
            self.heap.symbols.set_val(s, cond_val);
            (s, old)
        });

        self.debug_level += 1;
        let level = self.debug_level;

        // Collect visible active restarts (newest first, matching COMPUTE-RESTARTS).
        let mut restarts = Vec::new();
        let mut restart_ids = Vec::new();
        if allow_continue {
            restarts.push(DebugRestartInfo {
                index: 0,
                id: 0,
                name: "CONTINUE".to_string(),
                report: "Return from debugger / continue execution".to_string(),
            });
            restart_ids.push(u64::MAX);
        }
        let r_len = self.restart_stack.len();
        for i in (0..r_len).rev() {
            let r = self.restart_stack[i].clone();
            if self.restart_visible(&r, Some(cond_val)) {
                let name = r.name.map_or_else(
                    || "NIL".to_string(),
                    |s| self.heap.symbols.name(s).to_string(),
                );
                let idx = restarts.len();
                restarts.push(DebugRestartInfo {
                    index: idx,
                    id: r.id,
                    name,
                    report: r.report.clone(),
                });
                restart_ids.push(r.id);
            }
        }
        let abort_idx = restarts.len();
        restarts.push(DebugRestartInfo {
            index: abort_idx,
            id: 0,
            name: "ABORT".to_string(),
            report: if level > 1 {
                format!("Exit debugger level [{level}]")
            } else {
                "Return to top-level loop".to_string()
            },
        });

        let action = frontend.on_debug_entry(self, level, &rep, &restarts);

        self.debug_level = self.debug_level.saturating_sub(1);
        if let Some((sym, old)) = prev_debug_cond {
            self.heap.symbols.set_val(sym, old);
        }

        match action {
            DebugAction::Continue => {
                if allow_continue {
                    Ok(Value::NIL)
                } else {
                    self.invoke_named_restart("CONTINUE", &[], Some(cond_val), false)
                        .map_err(|e| match e {
                            ControlSignal::InvokeRestart { .. } => e,
                            _ => ControlSignal::Condition(rep),
                        })
                }
            }
            DebugAction::Abort { target_level } => Err(ControlSignal::DebugAbort { target_level }),
            DebugAction::ReturnFromFrame {
                frame_id,
                value,
                multiple_values,
            } => Err(ControlSignal::DebugReturn {
                frame_id,
                value,
                multiple_values,
            }),
            DebugAction::RestartFrame { frame_id, new_args } => Err(ControlSignal::DebugRestart {
                frame_id,
                new_args,
            }),
            DebugAction::InvokeRestart { index, args } => {
                if index >= abort_idx {
                    return Err(ControlSignal::DebugAbort {
                        target_level: level.saturating_sub(1),
                    });
                }
                if let Some(&rid) = restart_ids.get(index) {
                    if rid == u64::MAX && allow_continue {
                        return Ok(Value::NIL);
                    }
                    if let Some(active) = self.restart_stack.iter().find(|r| r.id == rid).cloned() {
                        return self.invoke_found_restart(&active, &args);
                    }
                }
                Err(ControlSignal::Condition(rep))
            }
        }
    }

    pub(crate) fn symbol_display_name(&self, sym: SymbolId) -> String {
        let entry = self.heap.symbols.get(sym);
        if self.heap.symbols.is_uninterned(sym) || entry.package.0 == u32::MAX {
            return format!("#:{}", entry.name);
        }
        let pkg = self.heap.symbols.package_name(entry.package);
        match pkg {
            "COMMON-LISP" | "COMMON-LISP-USER" => entry.name.clone(),
            "KEYWORD" => format!(":{}", entry.name),
            _ => format!("{pkg}:{}", entry.name),
        }
    }

    pub fn chunk_name(&self, bc_slot: Option<u32>, closure_idx: Option<u32>) -> String {
        if let Some(bi) = bc_slot
            && let Some(ch) = self.bytecode_chunks.get(bi as usize)
            && let Some(sym) = ch.name
        {
            return self.symbol_display_name(sym);
        }
        if let Some(ci) = closure_idx
            && let Some(c) = self.closures.get(ci as usize)
            && let Some(sym) = c.name
        {
            return self.symbol_display_name(sym);
        }
        "#<ANONYMOUS-FUNCTION>".to_string()
    }

    fn locals_for_bc_frame(
        &self,
        bc_slot: Option<u32>,
        stack: &[Value],
        frame_base: usize,
        pc: usize,
    ) -> (Option<SourceSpan>, Vec<DebugLocalVar>) {
        let Some(bi) = bc_slot else {
            return (None, Vec::new());
        };
        let Some(chunk) = self.bytecode_chunks.get(bi as usize) else {
            return (None, Vec::new());
        };
        let Some(ref info) = chunk.debug_info else {
            return (None, Vec::new());
        };
        let query_pc = pc.saturating_sub(1) as u32;
        let span = info.span_for_pc(query_pc);
        let mut locals = Vec::new();
        for lv in info.locals_at_pc(query_pc) {
            let slot_idx = frame_base + lv.slot as usize;
            let raw_slot = stack.get(slot_idx).copied().unwrap_or(Value::UNBOUND);
            let val = if lv.is_boxed {
                raw_slot
                    .as_fixnum()
                    .and_then(|cid| {
                        let c_id = cid as u32;
                        self.env_cell_bridges
                            .get(&c_id)
                            .map(|rc| *rc.borrow())
                            .or_else(|| self.lexical_cells.get(c_id as usize).copied())
                    })
                    .unwrap_or(raw_slot)
            } else {
                raw_slot
            };
            let name = self.heap.symbols.name(lv.name).to_string();
            if !locals.iter().any(|l: &DebugLocalVar| l.name == name) {
                locals.push(DebugLocalVar {
                    name,
                    value: val,
                    slot: Some(lv.slot),
                    is_boxed: lv.is_boxed,
                });
            }
        }
        (span, locals)
    }

    fn render_span_snippet(&self, span: SourceSpan) -> Option<String> {
        let mut out = String::new();
        let line_no = span.line.max(1);
        let fname = self.source_table.file_name(span.file_id);
        let line_str = self.source_table.line_text(span.file_id, line_no)?;
        let col_no = span.col.max(1);
        let _ = writeln!(out, "--> {fname}:{line_no}:{col_no}");
        let _ = writeln!(out, "{line_no} | {line_str}");
        let pad = " ".repeat(line_no.to_string().len());
        let offset = (col_no as usize).saturating_sub(1).min(line_str.len());
        let len = span.end.saturating_sub(span.start) as usize;
        let carets = if len == 0 || offset + len > line_str.len() {
            1
        } else {
            len.max(1)
        };
        let _ = write!(out, "{pad} | {}{}", " ".repeat(offset), "^".repeat(carets));
        Some(out)
    }

    pub fn debug_backtrace(&self, include_internal: bool) -> Vec<DebugFrameInfo> {
        let mut raw_frames = Vec::new();
        for lf in self.live_frames.iter().rev() {
            match lf {
                LiveFrame::Tier0 {
                    frame_id,
                    fn_name,
                    args,
                    env_vars,
                    span,
                    ..
                } => {
                    let mut locals = Vec::new();
                    for (sym, rc) in env_vars.iter().rev() {
                        let name = self.heap.symbols.name(*sym).to_string();
                        if !locals.iter().any(|l: &DebugLocalVar| l.name == name) {
                            locals.push(DebugLocalVar {
                                name,
                                value: *rc.borrow(),
                                slot: None,
                                is_boxed: true,
                            });
                        }
                    }
                    let is_internal = is_internal_fn_name(fn_name);
                    if include_internal || !is_internal {
                        raw_frames.push(DebugFrameInfo {
                            index: 0,
                            frame_id: *frame_id,
                            fn_name: fn_name.clone(),
                            args: args.clone(),
                            tier: "Tier-0",
                            span: *span,
                            snippet: span.and_then(|s| self.render_span_snippet(s)),
                            locals,
                            is_internal,
                        });
                    }
                }
                LiveFrame::Tier1Stack { stack_idx } => {
                    let Some(st) = self.debug_bc_stacks.get(*stack_idx) else {
                        continue;
                    };
                    // Innermost active frame in this Tier-1 stack first
                    let cur_name = self.chunk_name(st.cur_slot, st.cur_closure);
                    let cur_internal = is_internal_fn_name(&cur_name);
                    if st.cur_frame_id != 0 && (include_internal || !cur_internal) {
                        let (span, locals) = self.locals_for_bc_frame(
                            st.cur_slot,
                            &st.stack,
                            st.frame_base,
                            st.pc,
                        );
                        raw_frames.push(DebugFrameInfo {
                            index: 0,
                            frame_id: st.cur_frame_id,
                            fn_name: cur_name,
                            args: st.cur_args.clone(),
                            tier: "Tier-1",
                            span,
                            snippet: span.and_then(|s| self.render_span_snippet(s)),
                            locals,
                            is_internal: cur_internal,
                        });
                    }
                    for i in (0..st.frames.len()).rev() {
                        let (slot_opt, pc, base, closure_opt) = st.frames[i];
                        let (fid, fargs) = st
                            .dbg_frames
                            .get(i)
                            .cloned()
                            .unwrap_or((0, Vec::new()));
                        if fid == 0 {
                            continue;
                        }
                        let fname = self.chunk_name(slot_opt, closure_opt);
                        let is_int = is_internal_fn_name(&fname);
                        if !include_internal && is_int {
                            continue;
                        }
                        let (span, locals) =
                            self.locals_for_bc_frame(slot_opt, &st.stack, base, pc);
                        raw_frames.push(DebugFrameInfo {
                            index: 0,
                            frame_id: fid,
                            fn_name: fname,
                            args: fargs,
                            tier: "Tier-1",
                            span,
                            snippet: span.and_then(|s| self.render_span_snippet(s)),
                            locals,
                            is_internal: is_int,
                        });
                    }
                }
            }
        }
        for (idx, f) in raw_frames.iter_mut().enumerate() {
            f.index = idx;
        }
        raw_frames
    }

    pub fn debug_frame_locals(&self, frame_id: u64) -> Vec<DebugLocalVar> {
        self.debug_backtrace(true)
            .into_iter()
            .find(|f| f.frame_id == frame_id)
            .map(|f| f.locals)
            .unwrap_or_default()
    }

    pub fn debug_eval_in_frame(&mut self, frame_id: u64, code: &str) -> Result<Value, ControlSignal> {
        let mut eval_env = LexicalEnv::new();
        enum WriteBack {
            Tier0,
            Tier1 {
                stack_idx: usize,
                frame_base: usize,
                items: Vec<(SymbolId, u16, bool, Rc<RefCell<Value>>)>,
            },
        }
        let mut writeback = WriteBack::Tier0;

        for lf in self.live_frames.iter().rev() {
            match lf {
                LiveFrame::Tier0 {
                    frame_id: fid,
                    env_vars,
                    ..
                } if *fid == frame_id => {
                    for (sym, rc) in env_vars {
                        eval_env.bind_var_rc(*sym, Rc::clone(rc));
                    }
                    break;
                }
                LiveFrame::Tier1Stack { stack_idx } => {
                    let Some(st) = self.debug_bc_stacks.get(*stack_idx) else {
                        continue;
                    };
                    let target = if st.cur_frame_id == frame_id {
                        Some((st.cur_slot, st.frame_base, st.pc))
                    } else {
                        st.dbg_frames
                            .iter()
                            .position(|(fid, _)| *fid == frame_id)
                            .map(|i| {
                                let (sl, pc, base, _) = st.frames[i];
                                (sl, base, pc)
                            })
                    };
                    if let Some((Some(bi), base, pc)) = target {
                        let mut wb_items = Vec::new();
                        if let Some(info) = self
                            .bytecode_chunks
                            .get(bi as usize)
                            .and_then(|c| c.debug_info.as_ref())
                        {
                            let qpc = pc.saturating_sub(1) as u32;
                            for lv in info.locals_at_pc(qpc) {
                                let raw_slot = st
                                    .stack
                                    .get(base + lv.slot as usize)
                                    .copied()
                                    .unwrap_or(Value::NIL);
                                let rc = if lv.is_boxed {
                                    if let Some(cid) = raw_slot.as_fixnum() {
                                        let c_id = cid as u32;
                                        self.env_cell_bridges
                                            .get(&c_id)
                                            .cloned()
                                            .unwrap_or_else(|| {
                                                let v = self
                                                    .lexical_cells
                                                    .get(c_id as usize)
                                                    .copied()
                                                    .unwrap_or(Value::NIL);
                                                Rc::new(RefCell::new(v))
                                            })
                                    } else {
                                        Rc::new(RefCell::new(raw_slot))
                                    }
                                } else {
                                    Rc::new(RefCell::new(raw_slot))
                                };
                                eval_env.bind_var_rc(lv.name, Rc::clone(&rc));
                                wb_items.push((lv.name, lv.slot, lv.is_boxed, rc));
                            }
                        }
                        writeback = WriteBack::Tier1 {
                            stack_idx: *stack_idx,
                            frame_base: base,
                            items: wb_items,
                        };
                        break;
                    }
                }
                LiveFrame::Tier0 { .. } => {}
            }
        }

        let processed = self.preprocess_reader_macros(code)?;
        self.source_table.add_source("<debug-eval>", processed.clone());
        let mut reader = self.make_reader(&processed);
        let mut last = Value::NIL;
        let eval_res: Result<(), ControlSignal> = (|| {
            while let Some(form) = self.read_next_with_vm(&mut reader)? {
                last = self.eval(form, &mut eval_env)?;
            }
            Ok(())
        })();

        if let WriteBack::Tier1 {
            stack_idx,
            frame_base,
            items,
        } = writeback
            && let Some(st) = self.debug_bc_stacks.get_mut(stack_idx)
        {
            for (_, slot, is_boxed, rc) in items {
                let updated = *rc.borrow();
                if is_boxed {
                    if let Some(cid) = st
                        .stack
                        .get(frame_base + slot as usize)
                        .and_then(|v| v.as_fixnum())
                        && let Some(cell) = self.lexical_cells.get_mut(cid as usize)
                    {
                        *cell = updated;
                    }
                } else if let Some(slot_ref) = st.stack.get_mut(frame_base + slot as usize) {
                    *slot_ref = updated;
                }
            }
        }

        eval_res?;
        Ok(last)
    }

    fn trace_enter_cfg(
        &mut self,
        fname: String,
        cfg: &TraceConfig,
        args: &[Value],
    ) -> Result<(Option<usize>, Option<Instant>), ControlSignal> {
        let mut should_trace = true;
        if let Some(cond_fn) = cfg.condition {
            let mut tmp = LexicalEnv::new();
            should_trace = self
                .apply_function(cond_fn, args, &mut tmp)
                .is_ok_and(Value::is_truthy);
        }
        if !should_trace {
            return Ok((None, None));
        }
        let depth = self.trace_depth;
        self.trace_depth += 1;
        let indent = "  ".repeat(depth);
        let arg_strs: Vec<String> = args.iter().map(|&a| self.heap.prin1(a)).collect();
        let line = format!("{indent}{depth}: ({fname} {})\n", arg_strs.join(" "));
        let trace_out = self
            .heap
            .symbols
            .find_in(self.heap.symbols.cl_pkg, "*TRACE-OUTPUT*")
            .map(|s| self.heap.symbols.val(s));
        self.write_str_to_stream(trace_out, &line);

        let id = self.next_trace_id;
        self.next_trace_id += 1;
        let idx = self.trace_history.len();
        self.trace_history.push(TraceEvent {
            id,
            depth,
            fn_name: fname.clone(),
            args: args.to_vec(),
            values: None,
            duration_ns: 0,
            error: None,
        });
        if let Some(brk_fn) = cfg.break_cond {
            let mut tmp = LexicalEnv::new();
            if self
                .apply_function(brk_fn, args, &mut tmp)
                .is_ok_and(Value::is_truthy)
            {
                let rep = ConditionReport {
                    condition_type: "SIMPLE-CONDITION".to_string(),
                    message: format!("Trace breakpoint in {fname}"),
                    form: fname,
                    restarts: self.active_restarts.clone(),
                    instance: Value::UNBOUND,
                    handlers_invoked: true,
                    datum_raw: Value::UNBOUND.0,
                };
                let _ = self.invoke_debugger(rep, true)?;
            }
        }
        Ok((Some(idx), Some(Instant::now())))
    }

    fn trace_exit_name(
        &mut self,
        fname: &str,
        entry: (Option<usize>, Option<Instant>),
        res: &Result<Value, ControlSignal>,
    ) {
        let (Some(ev_idx), Some(t0)) = entry else {
            return;
        };
        let elapsed = t0.elapsed().as_nanos() as u64;
        self.trace_depth = self.trace_depth.saturating_sub(1);
        let depth = self.trace_depth;
        let indent = "  ".repeat(depth);
        let line = match res {
            Ok(v) => {
                let vals = if self.multiple_values.is_empty() {
                    vec![*v]
                } else {
                    self.multiple_values.clone()
                };
                let val_strs: Vec<String> = vals.iter().map(|&x| self.heap.prin1(x)).collect();
                if let Some(ev) = self.trace_history.get_mut(ev_idx) {
                    ev.values = Some(vals);
                    ev.duration_ns = elapsed;
                }
                format!("{indent}{depth}: {fname} returned {}\n", val_strs.join(", "))
            }
            Err(sig) => {
                let msg = sig.to_string();
                if let Some(ev) = self.trace_history.get_mut(ev_idx) {
                    ev.error = Some(msg.clone());
                    ev.duration_ns = elapsed;
                }
                format!("{indent}{depth}: {fname} exited abnormally: {msg}\n")
            }
        };
        let trace_out = self
            .heap
            .symbols
            .find_in(self.heap.symbols.cl_pkg, "*TRACE-OUTPUT*")
            .map(|s| self.heap.symbols.val(s));
        self.write_str_to_stream(trace_out, &line);
    }

    pub(crate) fn apply_setf_traced(
        &mut self,
        sym: SymbolId,
        fn_val: Value,
        args: &[Value],
        env: &mut LexicalEnv,
    ) -> Result<Value, ControlSignal> {
        if self.debug_flags & DEBUG_FLAG_TRACE != 0
            && let Some(cfg) = self.traced_setf_functions.get(&sym).cloned()
        {
            let fname = format!("(SETF {})", self.symbol_display_name(sym));
            let entry = self.trace_enter_cfg(fname.clone(), &cfg, args)?;
            let res = self.apply_function(fn_val, args, env);
            self.trace_exit_name(&fname, entry, &res);
            return res;
        }
        self.apply_function(fn_val, args, env)
    }

    pub(crate) fn debug_call_enter(
        &mut self,
        fn_sym: Option<SymbolId>,
        args: &[Value],
    ) -> Result<(Option<usize>, Option<Instant>), ControlSignal> {
        if let Some(sym) = fn_sym {
            if self.debug_flags & DEBUG_FLAG_BREAKPOINTS != 0 {
                self.check_breakpoint(sym, args)?;
            }
            if self.debug_flags & DEBUG_FLAG_TRACE != 0
                && let Some(cfg) = self.traced_functions.get(&sym).cloned()
            {
                let fname = self.symbol_display_name(sym);
                return self.trace_enter_cfg(fname, &cfg, args);
            }
        }
        Ok((None, None))
    }

    pub(crate) fn debug_call_exit(
        &mut self,
        fn_sym: Option<SymbolId>,
        entry: (Option<usize>, Option<Instant>),
        res: &Result<Value, ControlSignal>,
    ) {
        if entry.0.is_none() {
            return;
        }
        let fname = fn_sym.map_or_else(
            || "#<FN>".to_string(),
            |s| self.symbol_display_name(s),
        );
        self.trace_exit_name(&fname, entry, res);
    }

    fn check_breakpoint(&mut self, sym: SymbolId, args: &[Value]) -> Result<(), ControlSignal> {
        let mut hit = None;
        for bp in &mut self.breakpoints {
            if bp.enabled && bp.fn_sym == sym {
                bp.hit_count += 1;
                hit = Some((bp.id, bp.condition));
                break;
            }
        }
        let Some((bp_id, cond_opt)) = hit else {
            return Ok(());
        };
        if let Some(cond_fn) = cond_opt {
            let mut tmp = LexicalEnv::new();
            let ok = self
                .apply_function(cond_fn, args, &mut tmp)
                .is_ok_and(Value::is_truthy);
            if !ok {
                return Ok(());
            }
        }
        let fname = self.symbol_display_name(sym);
        let rep = ConditionReport {
            condition_type: "SIMPLE-CONDITION".to_string(),
            message: format!("Breakpoint #{bp_id} hit on {fname}"),
            form: fname,
            restarts: self.active_restarts.clone(),
            instance: Value::UNBOUND,
            handlers_invoked: true,
            datum_raw: Value::UNBOUND.0,
        };
        let _ = self.invoke_debugger(rep, true)?;
        Ok(())
    }

    pub fn set_breakpoint(&mut self, fn_sym: SymbolId, condition: Option<Value>) -> u64 {
        let id = self.next_breakpoint_id;
        self.next_breakpoint_id += 1;
        self.breakpoints.push(Breakpoint {
            id,
            fn_sym,
            condition,
            enabled: true,
            hit_count: 0,
        });
        self.recompute_debug_flags();
        id
    }

    pub fn remove_breakpoint(&mut self, id_or_sym: Option<u64>, sym_opt: Option<SymbolId>) -> usize {
        let before = self.breakpoints.len();
        self.breakpoints.retain(|bp| {
            if let Some(id) = id_or_sym
                && bp.id == id
            {
                return false;
            }
            if let Some(sym) = sym_opt
                && bp.fn_sym == sym
            {
                return false;
            }
            true
        });
        self.recompute_debug_flags();
        before - self.breakpoints.len()
    }

    pub(crate) fn maybe_step_before_eval(&mut self, form: Value) -> Result<(), ControlSignal> {
        if !self.step_state.active {
            return Ok(());
        }
        let depth = self.step_state.depth;
        let should_pause = match self.step_state.mode {
            StepAction::StepOver => depth <= self.step_state.target_depth,
            StepAction::StepOut => depth < self.step_state.target_depth,
            StepAction::Continue => false,
            StepAction::StepInto | StepAction::Eval(_) => true,
        };
        if !should_pause {
            return Ok(());
        }
        let span = self.source_table.span_of(form);
        let Some(frontend) = self.debugger_frontend.clone() else {
            return Ok(());
        };
        loop {
            let act = frontend.on_step(self, form, span, depth);
            match act {
                StepAction::StepInto => {
                    self.step_state.mode = StepAction::StepInto;
                    break;
                }
                StepAction::StepOver => {
                    self.step_state.mode = StepAction::StepOver;
                    self.step_state.target_depth = depth;
                    break;
                }
                StepAction::StepOut => {
                    self.step_state.mode = StepAction::StepOut;
                    self.step_state.target_depth = depth;
                    break;
                }
                StepAction::Continue => {
                    self.step_state.mode = StepAction::Continue;
                    break;
                }
                StepAction::Eval(expr) => {
                    self.step_state.active = false;
                    let res = self.eval_str(&expr);
                    self.step_state.active = true;
                    match res {
                        Ok(v) => {
                            let s = format!("=> {}\n", self.heap.prin1(v));
                            self.write_str_to_stream(None, &s);
                        }
                        Err(sig) => {
                            let s = format!("; Step eval error: {sig}\n");
                            self.write_str_to_stream(None, &s);
                        }
                    }
                }
            }
        }
        Ok(())
    }

    pub(crate) fn eval_trace(
        &mut self,
        tail: Value,
        form: Value,
    ) -> Result<Value, ControlSignal> {
        let specs = self
            .heap
            .list_to_vec(tail)
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
        if specs.is_empty() {
            let setf_sym = self.heap.symbols.intern_cl("SETF");
            let mut traced: Vec<Value> = self
                .traced_functions
                .keys()
                .map(|s| Value::from_symbol_raw(s.0))
                .collect();
            for s in self.traced_setf_functions.keys() {
                traced.push(self.heap.list(&[setf_sym, Value::from_symbol_raw(s.0)]));
            }
            return Ok(self.heap.list(&traced));
        }
        let setf_sym = self.heap.symbols.intern_cl("SETF");
        let mut added = Vec::new();
        for sp in specs {
            if let Some((is_setf, sym)) = self.parse_fn_specifier(sp) {
                let cfg = TraceConfig {
                    condition: None,
                    break_cond: None,
                };
                if is_setf {
                    self.traced_setf_functions.insert(sym, cfg);
                    added.push(self.heap.list(&[setf_sym, Value::from_symbol_raw(sym.0)]));
                } else {
                    self.traced_functions.insert(sym, cfg);
                    added.push(Value::from_symbol_raw(sym.0));
                }
            } else if sp.is_cons() {
                let parts = self
                    .heap
                    .list_to_vec(sp)
                    .map_err(|m| self.make_error("PROGRAM-ERROR", &m, sp))?;
                let Some((is_setf, sym)) = parts.first().and_then(|&v| self.parse_fn_specifier(v))
                else {
                    return Err(self.make_error("TYPE-ERROR", "TRACE expects function name", sp));
                };
                let mut condition = None;
                let mut break_cond = None;
                let mut i = 1;
                while i + 1 < parts.len() {
                    if let Some(kr) = parts[i].as_symbol_raw() {
                        match self.heap.symbols.name(SymbolId(kr)) {
                            "CONDITION" => {
                                let mut tmp = LexicalEnv::new();
                                condition = Some(self.eval(parts[i + 1], &mut tmp)?);
                            }
                            "BREAK" => {
                                let mut tmp = LexicalEnv::new();
                                break_cond = Some(self.eval(parts[i + 1], &mut tmp)?);
                            }
                            _ => {}
                        }
                    }
                    i += 2;
                }
                let cfg = TraceConfig {
                    condition,
                    break_cond,
                };
                if is_setf {
                    self.traced_setf_functions.insert(sym, cfg);
                    added.push(self.heap.list(&[setf_sym, Value::from_symbol_raw(sym.0)]));
                } else {
                    self.traced_functions.insert(sym, cfg);
                    added.push(Value::from_symbol_raw(sym.0));
                }
            }
        }
        self.recompute_debug_flags();
        Ok(self.heap.list(&added))
    }

    pub(crate) fn eval_untrace(
        &mut self,
        tail: Value,
        form: Value,
    ) -> Result<Value, ControlSignal> {
        let specs = self
            .heap
            .list_to_vec(tail)
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
        let setf_sym = self.heap.symbols.intern_cl("SETF");
        let removed = if specs.is_empty() {
            let mut keys: Vec<Value> = self
                .traced_functions
                .keys()
                .map(|s| Value::from_symbol_raw(s.0))
                .collect();
            for s in self.traced_setf_functions.keys() {
                keys.push(self.heap.list(&[setf_sym, Value::from_symbol_raw(s.0)]));
            }
            self.traced_functions.clear();
            self.traced_setf_functions.clear();
            keys
        } else {
            let mut keys = Vec::new();
            for sp in specs {
                if let Some((is_setf, sym)) = self.parse_fn_specifier(sp) {
                    if is_setf {
                        if self.traced_setf_functions.remove(&sym).is_some() {
                            keys.push(self.heap.list(&[setf_sym, Value::from_symbol_raw(sym.0)]));
                        }
                    } else if self.traced_functions.remove(&sym).is_some() {
                        keys.push(Value::from_symbol_raw(sym.0));
                    }
                }
            }
            keys
        };
        self.recompute_debug_flags();
        Ok(self.heap.list(&removed))
    }

    pub(crate) fn eval_step(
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
            return Err(self.make_error("PROGRAM-ERROR", "STEP expects exactly 1 form", form));
        }
        let saved = self.step_state.clone();
        self.step_state = StepState {
            active: true,
            mode: StepAction::StepInto,
            depth: 0,
            target_depth: 0,
        };
        self.recompute_debug_flags();
        let res = self.eval(args[0], env);
        self.step_state = saved;
        self.recompute_debug_flags();
        res
    }

    pub fn describe_string(&self, val: Value) -> String {
        let obj = self.inspect_object(val);
        let mut out = String::new();
        let _ = writeln!(out, "{} [{}]", obj.title, obj.type_name);
        if !obj.summary.is_empty() {
            let _ = writeln!(out, "  {}", obj.summary);
        }
        for f in obj.fields {
            let _ = writeln!(out, "  [{}] {}: {}", f.index, f.label, self.heap.prin1(f.value));
        }
        out
    }

    pub fn inspect_object(&self, val: Value) -> InspectObject {
        match val.tag() {
            Tag::Fixnum => {
                let n = val.as_fixnum().unwrap_or(0);
                InspectObject {
                    title: format!("{n}"),
                    type_name: "FIXNUM".to_string(),
                    summary: format!("60-bit signed integer (#x{n:X}, #b{n:b})"),
                    fields: Vec::new(),
                }
            }
            Tag::Char => {
                let ch = val.as_char().unwrap_or('\0');
                InspectObject {
                    title: format!("{ch:?}"),
                    type_name: "CHARACTER".to_string(),
                    summary: format!("Unicode scalar U+{:04X}", ch as u32),
                    fields: Vec::new(),
                }
            }
            Tag::ShortStr => InspectObject {
                title: self.heap.prin1(val),
                type_name: "SIMPLE-BASE-STRING".to_string(),
                summary: format!("Inline ShortStr ({} chars)", self.heap.get_str(val).map_or(0, |s| s.chars().count())),
                fields: Vec::new(),
            },
            Tag::HeapNumber => InspectObject {
                title: self.heap.prin1(val),
                type_name: if self.heap.get_bigint(val).is_some() {
                    "BIGNUM"
                } else if self.heap.get_ratio_big(val).is_some() {
                    "RATIO"
                } else if self.heap.get_complex(val).is_some() {
                    "COMPLEX"
                } else {
                    "DOUBLE-FLOAT"
                }
                .to_string(),
                summary: "Heap-allocated numeric value".to_string(),
                fields: Vec::new(),
            },
            Tag::SingleFloat => InspectObject {
                title: self.heap.prin1(val),
                type_name: "SINGLE-FLOAT".to_string(),
                summary: "32-bit IEEE 754 float".to_string(),
                fields: Vec::new(),
            },
            Tag::Symbol => {
                let sym = SymbolId(val.as_symbol_raw().unwrap());
                let entry = self.heap.symbols.get(sym);
                let mut fields = vec![
                    InspectField {
                        index: 0,
                        label: "VALUE".to_string(),
                        value: self.heap.symbols.val(sym),
                        editable: !entry.is_constant,
                    },
                    InspectField {
                        index: 1,
                        label: "FUNCTION".to_string(),
                        value: entry.function,
                        editable: true,
                    },
                    InspectField {
                        index: 2,
                        label: "PLIST".to_string(),
                        value: entry.plist,
                        editable: true,
                    },
                ];
                let flags = format!(
                    "special={} constant={} macro={}",
                    entry.is_special, entry.is_constant, entry.is_macro
                );
                let pkg = self.heap.symbols.package_name(entry.package);
                if let Some(sp) = self
                    .xref
                    .def_spans
                    .get(&(0, sym))
                    .or_else(|| self.xref.def_spans.get(&(1, sym)))
                {
                    let fname = self.source_table.file_name(sp.file_id);
                    fields.push(InspectField {
                        index: 3,
                        label: format!("SOURCE ({fname}:{}:{})", sp.line, sp.col),
                        value: Value::from_fixnum(i64::from(sp.line)),
                        editable: false,
                    });
                }
                InspectObject {
                    title: self.symbol_display_name(sym),
                    type_name: "SYMBOL".to_string(),
                    summary: format!("Package: {pkg}; {flags}"),
                    fields,
                }
            }
            Tag::Cons => {
                let mut fields = Vec::new();
                let mut cur = val;
                let mut idx = 0usize;
                while let Some(cid) = cur.as_cons() {
                    if idx >= 64 {
                        fields.push(InspectField {
                            index: idx,
                            label: "...tail".to_string(),
                            value: cur,
                            editable: false,
                        });
                        break;
                    }
                    let car = self.heap.conses.car(cid);
                    let cdr = self.heap.conses.cdr(cid);
                    fields.push(InspectField {
                        index: idx,
                        label: format!("[{idx}]"),
                        value: car,
                        editable: true,
                    });
                    idx += 1;
                    cur = cdr;
                    if !cur.is_nil() && !cur.is_cons() {
                        fields.push(InspectField {
                            index: idx,
                            label: "CDR".to_string(),
                            value: cur,
                            editable: true,
                        });
                        break;
                    }
                }
                InspectObject {
                    title: self.heap.prin1(val),
                    type_name: "CONS".to_string(),
                    summary: format!("Cons/List ({idx} shown)"),
                    fields,
                }
            }
            Tag::Vector => {
                if let Some(ht_id) = self.heap.hash_table_id(val) {
                    let ht = &self.heap.hash_tables[ht_id];
                    let mut fields = Vec::new();
                    for (i, (k, v)) in ht.iter().take(64).enumerate() {
                        fields.push(InspectField {
                            index: i,
                            label: self.heap.prin1(k),
                            value: v,
                            editable: false,
                        });
                    }
                    return InspectObject {
                        title: format!("#<HASH-TABLE {:?} count={}>", ht.test, ht.len()),
                        type_name: "HASH-TABLE".to_string(),
                        summary: format!("Test: {:?}, entries: {}", ht.test, ht.len()),
                        fields,
                    };
                }
                if let Some((_sub, v_idx)) = val.as_vector()
                    && let Some(vec) = self.heap.vectors.get(v_idx as usize)
                {
                    let (type_name, fields, summary) = match vec {
                        SpecializedVector::General(items) => {
                            let fs = items
                                .iter()
                                .take(64)
                                .enumerate()
                                .map(|(i, &v)| InspectField {
                                    index: i,
                                    label: format!("[{i}]"),
                                    value: v,
                                    editable: true,
                                })
                                .collect();
                            (
                                "SIMPLE-VECTOR",
                                fs,
                                format!("General vector, length {}", items.len()),
                            )
                        }
                        SpecializedVector::GeneralSlice { .. } => {
                            let items = self
                                .heap
                                .vectors
                                .general_at(v_idx as usize)
                                .unwrap_or(&[]);
                            let fs = items
                                .iter()
                                .take(64)
                                .enumerate()
                                .map(|(i, &v)| InspectField {
                                    index: i,
                                    label: format!("[{i}]"),
                                    value: v,
                                    editable: true,
                                })
                                .collect();
                            (
                                "SIMPLE-VECTOR",
                                fs,
                                format!("General vector, length {}", items.len()),
                            )
                        }
                        SpecializedVector::String(s) => (
                            "STRING",
                            Vec::new(),
                            format!("String length {} bytes / {} chars", s.len(), s.chars().count()),
                        ),
                        SpecializedVector::StringSlice {
                            base_idx,
                            start,
                            len,
                        } => {
                            let st = *start as usize;
                            let en = st + (*len as usize);
                            let s = &self.heap.vectors[*base_idx as usize]
                                .as_str()
                                .unwrap_or("")[st..en];
                            (
                                "STRING",
                                Vec::new(),
                                format!(
                                    "StringSlice length {} bytes / {} chars",
                                    s.len(),
                                    s.chars().count()
                                ),
                            )
                        }
                        SpecializedVector::F64(fs) => (
                            "DOUBLE-FLOAT-ARRAY",
                            Vec::new(),
                            format!("Unboxed f64 vector, length {}", fs.len()),
                        ),
                        SpecializedVector::I32(xs) => (
                            "SIGNED-BYTE-32-ARRAY",
                            Vec::new(),
                            format!("Unboxed i32 vector, length {}", xs.len()),
                        ),
                        SpecializedVector::U8(bs) => (
                            "UNSIGNED-BYTE-8-ARRAY",
                            Vec::new(),
                            format!("Byte vector, length {}", bs.len()),
                        ),
                    };
                    return InspectObject {
                        title: self.heap.prin1(val),
                        type_name: type_name.to_string(),
                        summary,
                        fields,
                    };
                }
                InspectObject {
                    title: self.heap.prin1(val),
                    type_name: "VECTOR".to_string(),
                    summary: String::new(),
                    fields: Vec::new(),
                }
            }
            Tag::Instance => {
                if let Some((cid, inst_idx)) = self.instance_class_and_idx(val)
                    && let Some(meta) = self.classes.get(cid.0 as usize)
                    && let Some(slot_vals) = self.heap.instances.get(inst_idx as usize)
                {
                    let cname = self.symbol_display_name(meta.name);
                    let mut fields = Vec::with_capacity(meta.slots.len());
                    for (i, (sn, _, _)) in meta.slots.iter().enumerate() {
                        let sv = slot_vals.get(i).copied().unwrap_or(Value::UNBOUND);
                        fields.push(InspectField {
                            index: i,
                            label: self.heap.symbols.name(*sn).to_string(),
                            value: sv,
                            editable: true,
                        });
                    }
                    return InspectObject {
                        title: format!("#<{cname} #{inst_idx}>"),
                        type_name: cname,
                        summary: format!("{} slots", meta.slots.len()),
                        fields,
                    };
                }
                InspectObject {
                    title: self.heap.prin1(val),
                    type_name: "INSTANCE".to_string(),
                    summary: String::new(),
                    fields: Vec::new(),
                }
            }
            Tag::Function => {
                let (kind, idx) = val.as_function().unwrap_or((0, 0));
                match kind {
                    0 => {
                        let c = &self.closures[idx as usize];
                        let name = c.name.map_or_else(
                            || "#<LAMBDA>".to_string(),
                            |s| self.symbol_display_name(s),
                        );
                        InspectObject {
                            title: format!("#<CLOSURE {name}>"),
                            type_name: "COMPILED/CLOSURE".to_string(),
                            summary: format!(
                                "Tier: {}; body forms: {}; upvals: {}",
                                if c.compiled_bc.is_some() { "Bytecode" } else { "Tier-0" },
                                c.body.len(),
                                c.upval_cells.len()
                            ),
                            fields: Vec::new(),
                        }
                    }
                    1 => InspectObject {
                        title: format!("#<BUILTIN {}>", self.builtins[idx as usize].0),
                        type_name: "BUILTIN-FUNCTION".to_string(),
                        summary: "Safe Rust primitive".to_string(),
                        fields: Vec::new(),
                    },
                    2 => {
                        let ch = &self.bytecode_chunks[idx as usize];
                        let name = ch.name.map_or_else(
                            || "#<BYTECODE>".to_string(),
                            |s| self.symbol_display_name(s),
                        );
                        InspectObject {
                            title: format!("#<BYTECODE-FUNCTION {name}>"),
                            type_name: "BYTECODE-FUNCTION".to_string(),
                            summary: format!(
                                "Ops: {}; consts: {}; JIT: {}",
                                ch.code.len(),
                                ch.consts.len(),
                                ch.jit_code.is_some()
                            ),
                            fields: Vec::new(),
                        }
                    }
                    3 => {
                        let gf = &self.generics[idx as usize];
                        InspectObject {
                            title: format!("#<STANDARD-GENERIC-FUNCTION {}>", self.symbol_display_name(gf.name)),
                            type_name: "STANDARD-GENERIC-FUNCTION".to_string(),
                            summary: format!("{} methods", gf.methods.len()),
                            fields: Vec::new(),
                        }
                    }
                    _ => InspectObject {
                        title: self.heap.prin1(val),
                        type_name: "FUNCTION".to_string(),
                        summary: String::new(),
                        fields: Vec::new(),
                    },
                }
            }
            Tag::Unbound => InspectObject {
                title: "#<UNBOUND>".to_string(),
                type_name: "UNBOUND".to_string(),
                summary: String::new(),
                fields: Vec::new(),
            },
        }
    }

    pub fn inspect_set_field(
        &mut self,
        container: Value,
        field_idx: usize,
        new_val: Value,
    ) -> Result<(), ControlSignal> {
        match container.tag() {
            Tag::Symbol => {
                let sym = SymbolId(container.as_symbol_raw().unwrap());
                match field_idx {
                    0 => self.heap.symbols.set_val(sym, new_val),
                    1 => self.heap.symbols.get_mut(sym).function = new_val,
                    2 => self.heap.symbols.get_mut(sym).plist = new_val,
                    _ => {
                        return Err(self.make_error("PROGRAM-ERROR", "Field is read-only", container));
                    }
                }
                Ok(())
            }
            Tag::Cons => {
                let mut cur = container;
                for _ in 0..field_idx {
                    let Some(cid) = cur.as_cons() else {
                        return Err(self.make_error("INDEX-ERROR", "Cons field out of bounds", container));
                    };
                    let next = self.heap.conses.cdr(cid);
                    if !next.is_cons() && cur.is_cons() {
                        self.heap.conses.set_cdr(cid, new_val);
                        return Ok(());
                    }
                    cur = next;
                }
                let Some(cid) = cur.as_cons() else {
                    return Err(self.make_error("INDEX-ERROR", "Cons field out of bounds", container));
                };
                self.heap.conses.set_car(cid, new_val);
                Ok(())
            }
            Tag::Vector => {
                if let Some((0, v_idx)) = container.as_vector()
                    && let Some(SpecializedVector::General(vec)) =
                        self.heap.vectors.get_mut(v_idx as usize)
                    && let Some(slot) = vec.get_mut(field_idx)
                {
                    *slot = new_val;
                    return Ok(());
                }
                Err(self.make_error("TYPE-ERROR", "Vector field is not editable", container))
            }
            Tag::Instance => {
                if let Some((_, inst_idx)) = self.instance_class_and_idx(container)
                    && let Some(slots) = self.heap.instances.get_mut(inst_idx as usize)
                    && let Some(slot) = slots.get_mut(field_idx)
                {
                    *slot = new_val;
                    return Ok(());
                }
                Err(self.make_error("INDEX-ERROR", "Instance slot index out of bounds", container))
            }
            _ => Err(self.make_error("TYPE-ERROR", "Object has no editable fields", container)),
        }
    }

    pub(crate) fn register_debug_builtins(&mut self) {
        let cl_pkg = self.heap.symbols.cl_pkg;

        self.def_builtin("BREAK", |vm, args| {
            let msg = if let Some(&first) = args.first()
                && let Some(fmt_str) = vm.heap.get_str(first)
            {
                vm.format_control(&fmt_str, &args[1..])?.0
            } else {
                "Break".to_string()
            };
            let rep = ConditionReport {
                condition_type: "SIMPLE-CONDITION".to_string(),
                message: msg.clone(),
                form: format!("(BREAK {:?})", msg),
                restarts: vm.active_restarts.clone(),
                instance: Value::UNBOUND,
                handlers_invoked: true,
                datum_raw: Value::UNBOUND.0,
            };
            vm.invoke_debugger(rep, true)
        });

        self.def_builtin("INVOKE-DEBUGGER", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "INVOKE-DEBUGGER requires 1 argument",
                    Value::NIL,
                ));
            }
            let cond = args[0];
            let cond_sym = vm.heap.symbols.intern_cl("CONDITION");
            if !vm.check_typep(cond, cond_sym)? {
                return Err(vm.make_error("TYPE-ERROR", "Expected a CONDITION", cond));
            }
            let msg = vm
                .format_condition_str(cond)
                .unwrap_or_else(|| vm.heap.princ(cond));
            let ctype = if let Some((cid, _)) = vm.instance_class_and_idx(cond) {
                vm.heap.symbols.name(vm.classes[cid.0 as usize].name).to_string()
            } else {
                "SIMPLE-ERROR".to_string()
            };
            let rep = ConditionReport {
                condition_type: ctype,
                message: msg.clone(),
                form: vm.heap.prin1(cond),
                restarts: vm.active_restarts.clone(),
                instance: if cond.as_instance().is_some() {
                    cond
                } else {
                    Value::UNBOUND
                },
                handlers_invoked: true,
                datum_raw: cond.0,
            };
            vm.invoke_debugger(rep, false)
        });

        self.def_builtin("DESCRIBE", |vm, args| {
            if args.is_empty() || args.len() > 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "DESCRIBE requires 1 or 2 arguments",
                    Value::NIL,
                ));
            }
            let stream_opt = args.get(1).copied();
            let resolved_stream = match stream_opt {
                None | Some(Value::NIL) => vm
                    .heap
                    .symbols
                    .find_in(vm.heap.symbols.cl_pkg, "*STANDARD-OUTPUT*")
                    .map_or(Value::T, |sym| vm.heap.symbols.val(sym)),
                Some(Value::T) => vm
                    .heap
                    .symbols
                    .find_in(vm.heap.symbols.cl_pkg, "*TERMINAL-IO*")
                    .map_or(Value::T, |sym| vm.heap.symbols.val(sym)),
                Some(v) => v,
            };
            let do_fn = vm
                .heap
                .symbols
                .find_in(vm.heap.symbols.cl_pkg, "DESCRIBE-OBJECT")
                .map_or(Value::UNBOUND, |sym| vm.heap.symbols.get(sym).function);
            if matches!(do_fn.as_function(), Some((3, gf_idx)) if vm.generics.get(gf_idx as usize).is_some_and(|g| g.methods.len() > 1))
            {
                let mut env = LexicalEnv::new();
                let _ = vm.apply_function(do_fn, &[args[0], resolved_stream], &mut env)?;
            } else {
                let text = vm.describe_string(args[0]);
                vm.write_str_to_stream(stream_opt, &text);
            }
            vm.multiple_values.clear();
            vm.multiple_values_zero = true;
            Ok(Value::NIL)
        });

        self.def_builtin("DESCRIBE-OBJECT", |vm, args| {
            if args.len() != 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "DESCRIBE-OBJECT requires 2 arguments",
                    Value::NIL,
                ));
            }
            let text = vm.describe_string(args[0]);
            vm.write_str_to_stream(Some(args[1]), &text);
            vm.multiple_values.clear();
            vm.multiple_values_zero = true;
            Ok(Value::NIL)
        });

        self.def_builtin("INSPECT", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "INSPECT requires 1 argument",
                    Value::NIL,
                ));
            }
            let handled = if let Some(fe) = vm.debugger_frontend.clone() {
                fe.on_inspect(vm, args[0])
            } else {
                false
            };
            if !handled {
                let text = vm.describe_string(args[0]);
                vm.write_str_to_stream(None, &text);
            }
            Ok(args[0])
        });

        // `RUCL-DEBUG` package for SLY/CLISP extensions: Trace History, Stickers, Breakpoints, Presentations
        let _ = self.heap.symbols.make_package("RUCL-DEBUG", &[], &[cl_pkg]);

        self.def_builtin_in_pkg("RUCL-DEBUG", "V", |vm, args| {
            let idx = args
                .first()
                .and_then(|v| v.as_fixnum())
                .filter(|&n| n >= 1)
                .ok_or_else(|| {
                    vm.make_error("TYPE-ERROR", "Presentation index must be >= 1", Value::NIL)
                })? as usize;
            vm.get_presentation(idx).ok_or_else(|| {
                vm.make_error(
                    "ERROR",
                    &format!("Presentation #v{idx} does not exist"),
                    Value::from_fixnum(idx as i64),
                )
            })
        });

        self.def_builtin_in_pkg("RUCL-DEBUG", "TRACE-HISTORY", |vm, _| {
            let entries: Vec<Value> = vm
                .trace_history
                .iter()
                .map(|ev| {
                    let fname = vm.heap.alloc_str(&ev.fn_name);
                    let args_list = vm.heap.list(&ev.args);
                    let vals_list = match &ev.values {
                        Some(vs) => vm.heap.list(vs),
                        None => Value::NIL,
                    };
                    let dur = Value::from_fixnum(ev.duration_ns as i64);
                    vm.heap.list(&[fname, args_list, vals_list, dur])
                })
                .collect();
            Ok(vm.heap.list(&entries))
        });

        self.def_builtin_in_pkg("RUCL-DEBUG", "CLEAR-TRACE-HISTORY", |vm, _| {
            vm.trace_history.clear();
            Ok(Value::T)
        });

        self.def_builtin_in_pkg("RUCL-DEBUG", "%RECORD-STICKER", |vm, args| {
            let label = args
                .first()
                .and_then(|&v| vm.heap.get_str(v))
                .unwrap_or_else(|| "STICKER".to_string());
            let val = args.get(1).copied().unwrap_or(Value::NIL);
            let mvs = vm.multiple_values.clone();
            let id = if let Some(existing) = vm.stickers.iter_mut().find(|s| s.label == label) {
                existing.hit_count += 1;
                existing.values.push(val);
                existing.id
            } else {
                let id = vm.next_sticker_id;
                vm.next_sticker_id += 1;
                vm.stickers.push(StickerRecord {
                    id,
                    label,
                    span: None,
                    values: vec![val],
                    hit_count: 1,
                });
                id
            };
            let _ = id;
            vm.recompute_debug_flags();
            vm.multiple_values = mvs;
            Ok(val)
        });

        self.def_builtin_in_pkg("RUCL-DEBUG", "STICKERS", |vm, _| {
            let out: Vec<Value> = vm
                .stickers
                .iter()
                .map(|s| {
                    let lbl = vm.heap.alloc_str(&s.label);
                    let hits = Value::from_fixnum(s.hit_count as i64);
                    let vals = vm.heap.list(&s.values);
                    vm.heap.list(&[lbl, hits, vals])
                })
                .collect();
            Ok(vm.heap.list(&out))
        });

        self.def_builtin_in_pkg("RUCL-DEBUG", "CLEAR-STICKERS", |vm, _| {
            vm.stickers.clear();
            vm.recompute_debug_flags();
            Ok(Value::T)
        });

        self.def_builtin_in_pkg("RUCL-DEBUG", "SET-BREAKPOINT", |vm, args| {
            let Some(sr) = args.first().and_then(|v| v.as_symbol_raw()) else {
                return Err(vm.make_error(
                    "TYPE-ERROR",
                    "SET-BREAKPOINT expects a function symbol",
                    Value::NIL,
                ));
            };
            let cond = args.get(1).copied().filter(|v| !v.is_nil());
            let id = vm.set_breakpoint(SymbolId(sr), cond);
            Ok(Value::from_fixnum(id as i64))
        });

        self.def_builtin_in_pkg("RUCL-DEBUG", "REMOVE-BREAKPOINT", |vm, args| {
            let arg = args.first().copied().unwrap_or(Value::NIL);
            let removed = if let Some(id) = arg.as_fixnum() {
                vm.remove_breakpoint(Some(id as u64), None)
            } else if let Some(sr) = arg.as_symbol_raw() {
                vm.remove_breakpoint(None, Some(SymbolId(sr)))
            } else {
                0
            };
            Ok(Value::from_fixnum(removed as i64))
        });

        self.def_builtin_in_pkg("RUCL-DEBUG", "LIST-BREAKPOINTS", |vm, _| {
            let items: Vec<Value> = vm
                .breakpoints
                .iter()
                .map(|bp| {
                    let id = Value::from_fixnum(bp.id as i64);
                    let sym = Value::from_symbol_raw(bp.fn_sym.0);
                    let hits = Value::from_fixnum(bp.hit_count as i64);
                    vm.heap.list(&[id, sym, hits])
                })
                .collect();
            Ok(vm.heap.list(&items))
        });

        self.def_builtin_in_pkg("RUCL-DEBUG", "ENABLE-BREAK-ON-ERROR", |vm, _| {
            vm.debug_flags |= DEBUG_FLAG_ON_ERROR;
            Ok(Value::T)
        });

        self.def_builtin_in_pkg("RUCL-DEBUG", "DISABLE-BREAK-ON-ERROR", |vm, _| {
            vm.debug_flags &= !DEBUG_FLAG_ON_ERROR;
            Ok(Value::NIL)
        });

        self.def_builtin_in_pkg("RUCL-DEBUG", "RECORD-EVAL", |vm, args| {
            let src = args
                .first()
                .and_then(|&v| vm.heap.get_str(v))
                .ok_or_else(|| {
                    vm.make_error("TYPE-ERROR", "RECORD-EVAL expects a Lisp form string", Value::NIL)
                })?;
            let run = vm.record_eval(&src);
            let msg = if let Some(err) = run.error {
                format!("ERROR({}) after {} steps", err, run.total_steps)
            } else {
                format!(
                    "{} ({} steps)",
                    run.result.as_deref().unwrap_or("NIL"),
                    run.total_steps
                )
            };
            Ok(vm.heap.alloc_str(&msg))
        });

        self.def_builtin_in_pkg("RUCL-DEBUG", "TIMELINE-SUMMARY", |vm, _| {
            let Some(sum) = vm.timeline_summary() else {
                return Ok(Value::NIL);
            };
            let s = format!(
                "steps={} cursor={} calls={} var-writes={} heap-writes={} conditions={}",
                sum.total_steps,
                sum.cursor_step,
                sum.call_count,
                sum.var_write_count,
                sum.heap_write_count,
                sum.condition_count
            );
            Ok(vm.heap.alloc_str(&s))
        });

        self.def_builtin_in_pkg("RUCL-DEBUG", "TIMELINE-GOTO", |vm, args| {
            let step = args
                .first()
                .and_then(|v| v.as_fixnum())
                .filter(|&n| n >= 0)
                .ok_or_else(|| {
                    vm.make_error(
                        "TYPE-ERROR",
                        "TIMELINE-GOTO expects non-negative fixnum step",
                        Value::NIL,
                    )
                })? as usize;
            let view = vm
                .timeline_goto(step)
                .map_err(|m| vm.make_error("ERROR", &m, Value::NIL))?;
            Ok(Value::from_fixnum(view.current_step as i64))
        });

        self.def_builtin_in_pkg("RUCL-DEBUG", "TIMELINE-BACK", |vm, args| {
            let n = args
                .first()
                .and_then(|v| v.as_fixnum())
                .unwrap_or(1)
                .max(0) as usize;
            let view = vm
                .timeline_step_back(n)
                .map_err(|m| vm.make_error("ERROR", &m, Value::NIL))?;
            Ok(Value::from_fixnum(view.current_step as i64))
        });

        self.def_builtin_in_pkg("RUCL-DEBUG", "TIMELINE-FORWARD", |vm, args| {
            let n = args
                .first()
                .and_then(|v| v.as_fixnum())
                .unwrap_or(1)
                .max(0) as usize;
            let view = vm
                .timeline_step_forward(n)
                .map_err(|m| vm.make_error("ERROR", &m, Value::NIL))?;
            Ok(Value::from_fixnum(view.current_step as i64))
        });

        self.def_builtin_in_pkg("RUCL-DEBUG", "REVERSE-WATCH", |vm, args| {
            let query = args
                .first()
                .map(|&v| vm.designator_str(v))
                .unwrap_or_default();
            let from_step = args
                .get(1)
                .and_then(|v| v.as_fixnum())
                .filter(|&n| n >= 0)
                .map(|n| n as usize);
            let hits = vm.timeline_reverse_watch(&query, from_step);
            let items: Vec<Value> = hits
                .into_iter()
                .map(|ev| {
                    let s = Value::from_fixnum(ev.step as i64);
                    let f = vm.heap.alloc_str(&ev.fn_name);
                    let t = vm.heap.alloc_str(&ev.target);
                    let ov = vm.heap.alloc_str(&ev.old_val);
                    let nv = vm.heap.alloc_str(&ev.new_val);
                    vm.heap.list(&[s, f, t, ov, nv])
                })
                .collect();
            Ok(vm.heap.list(&items))
        });

        self.def_builtin_in_pkg("RUCL-DEBUG", "FORK-AND-REPLAY", |vm, args| {
            let patch = args
                .first()
                .and_then(|&v| vm.heap.get_str(v))
                .ok_or_else(|| {
                    vm.make_error("TYPE-ERROR", "FORK-AND-REPLAY expects patch string", Value::NIL)
                })?;
            let branch_name = args.get(1).and_then(|&v| vm.heap.get_str(v));
            let cmp = vm
                .timeline_fork_and_replay(&patch, branch_name, None)
                .map_err(|m| vm.make_error("ERROR", &m, Value::NIL))?;
            Ok(vm.heap.alloc_str(&cmp.branch_id))
        });

        self.def_builtin_in_pkg("RUCL-DEBUG", "COMMIT-BRANCH", |vm, args| {
            let bid = args
                .first()
                .and_then(|&v| vm.heap.get_str(v))
                .ok_or_else(|| {
                    vm.make_error("TYPE-ERROR", "COMMIT-BRANCH expects branch id string", Value::NIL)
                })?;
            vm.commit_branch(&bid)
                .map_err(|m| vm.make_error("ERROR", &m, Value::NIL))?;
            Ok(Value::T)
        });

        self.def_builtin_in_pkg("RUCL-DEBUG", "DISCARD-BRANCH", |vm, args| {
            let bid = args
                .first()
                .and_then(|&v| vm.heap.get_str(v))
                .ok_or_else(|| {
                    vm.make_error("TYPE-ERROR", "DISCARD-BRANCH expects branch id string", Value::NIL)
                })?;
            vm.discard_branch(&bid)
                .map_err(|m| vm.make_error("ERROR", &m, Value::NIL))?;
            Ok(Value::T)
        });

        self.eval_str(
            "(defmacro rucl-debug:stick (label form)
               (let ((vals (gensym \"STICK-VALS\"))
                     (primary (gensym \"STICK-PRI\")))
                 `(let ((,vals (multiple-value-list ,form)))
                    (let ((,primary (car ,vals)))
                      (values-list (prog1 ,vals
                                     (rucl-debug::%record-sticker ,label ,primary)))))))",
        )
        .expect("RUCL-DEBUG:STICK macro must compile cleanly");

        // `SB-DEBUG` package
        let sb_dbg_pkg = self.heap.symbols.make_package("SB-DEBUG", &[], &[cl_pkg]);
        let dbg_cond_sym = self.heap.symbols.intern_in(sb_dbg_pkg, "*DEBUG-CONDITION*");
        self.heap.symbols.export(sb_dbg_pkg, dbg_cond_sym);
        self.heap.symbols.get_mut(dbg_cond_sym).is_special = true;
        self.heap.symbols.set_val(dbg_cond_sym, Value::NIL);
        self.sb_debug_cond_sym = Some(dbg_cond_sym);

        self.def_builtin_in_pkg("SB-DEBUG", "LIST-BACKTRACE", |vm, args| {
            let include_int = args.first().is_some_and(|v| !v.is_nil());
            let frames = vm.debug_backtrace(include_int);
            let out: Vec<Value> = frames
                .into_iter()
                .map(|f| {
                    let fname = vm.heap.alloc_str(&f.fn_name);
                    let fargs = vm.heap.list(&f.args);
                    vm.heap.cons(fname, fargs)
                })
                .collect();
            Ok(vm.heap.list(&out))
        });

        self.def_builtin_in_pkg("SB-DEBUG", "PRINT-BACKTRACE", |vm, args| {
            let mut stream_opt = None;
            let mut count = usize::MAX;
            for pair in args.chunks(2) {
                if pair.len() == 2 {
                    match vm.designator_str(pair[0]).as_str() {
                        "STREAM" => stream_opt = Some(pair[1]),
                        "COUNT" => {
                            if let Some(n) = pair[1].as_fixnum()
                                && n >= 0
                            {
                                count = n as usize;
                            }
                        }
                        _ => {}
                    }
                }
            }
            let frames = vm.debug_backtrace(false);
            let mut out = String::new();
            for f in frames.into_iter().take(count) {
                let args_s: Vec<String> = f.args.iter().map(|&a| vm.heap.prin1(a)).collect();
                let _ = writeln!(out, "{}: ({} {})", f.index, f.fn_name, args_s.join(" "));
            }
            vm.write_str_to_stream(stream_opt, &out);
            vm.multiple_values.clear();
            Ok(Value::NIL)
        });

        self.def_builtin_in_pkg("SB-DEBUG", "VAR", |vm, args| {
            let name = args
                .first()
                .map(|&v| vm.designator_str(v))
                .unwrap_or_default();
            let frame_idx = args
                .get(1)
                .and_then(|v| v.as_fixnum())
                .unwrap_or(0)
                .max(0) as usize;
            let bt = vm.debug_backtrace(false);
            let Some(frame) = bt.get(frame_idx) else {
                return Ok(Value::NIL);
            };
            if let Some(lv) = frame.locals.iter().find(|l| l.name == name) {
                return Ok(lv.value);
            }
            Ok(Value::NIL)
        });

        self.def_builtin_in_pkg("SB-DEBUG", "ARG", |vm, args| {
            let arg_idx = args
                .first()
                .and_then(|v| v.as_fixnum())
                .unwrap_or(0)
                .max(0) as usize;
            let frame_idx = args
                .get(1)
                .and_then(|v| v.as_fixnum())
                .unwrap_or(0)
                .max(0) as usize;
            let bt = vm.debug_backtrace(false);
            Ok(bt
                .get(frame_idx)
                .and_then(|f| f.args.get(arg_idx).copied())
                .unwrap_or(Value::NIL))
        });

        // `#vN` presentation reader macro: `#v1` -> `(rucl-debug:v 1)`
        let v_macro_fn = self.def_builtin_anonymous(|vm, args| {
            let stream_val = args.first().copied().unwrap_or(Value::NIL);
            let arg_val = args.get(2).copied().unwrap_or(Value::NIL);
            let idx = if let Some(n) = arg_val.as_fixnum() {
                n
            } else if let Some(s) = vm.heap.get_str(stream_val) {
                s.trim().parse::<i64>().unwrap_or(1)
            } else {
                1
            };
            let v_sym = vm
                .heap
                .symbols
                .find_in(
                    vm.heap.symbols.find_package("RUCL-DEBUG").unwrap(),
                    "V",
                )
                .unwrap();
            Ok(vm.heap.list(&[
                Value::from_symbol_raw(v_sym.0),
                Value::from_fixnum(idx),
            ]))
        });
        self.dispatch_reader_macros.insert(('#', 'V'), v_macro_fn);
    }

    fn def_builtin_anonymous(&mut self, func: crate::BuiltinFn) -> Value {
        let idx = self.builtins.len() as u32;
        self.builtins.push(("ANONYMOUS-BUILTIN", func));
        self.builtin_arities.push((0, u8::MAX));
        Value::from_function(1, idx)
    }

    pub fn eval_str_in_env(
        &mut self,
        source_name: &str,
        src: &str,
        env: &mut LexicalEnv,
    ) -> Result<Value, ControlSignal> {
        let processed = self.preprocess_reader_macros(src)?;
        self.source_table.add_source(source_name, processed.clone());
        let mut reader = self.make_reader(&processed);
        let mut last = Value::NIL;
        while let Some(form) = self.read_next_with_vm(&mut reader)? {
            last = self.eval(form, env)?;
        }
        Ok(last)
    }
}
