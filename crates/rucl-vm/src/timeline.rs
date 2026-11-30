//! Complete VM World Snapshots, Structural World Diffs, Deterministic
//! Time-Travel Execution Recorder (`play-back` / `play-forward` / `goto_step`),
//! Reverse Watchpoints, and Speculative Fork-Patch-Replay Branches.

use crate::debug::DEBUG_FLAG_RECORD;
use crate::debug_info::{SourceSpan, SourceTable, XrefIndex};
use crate::{
    BytecodeChunk, ClassMeta, Closure, ControlSignal, GenericFunction, NativeClosure, Vm,
};
use rucl_core::{ClassId, HeapSnapshot, PackageId, SymbolId, Value};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::path::PathBuf;
use std::rc::Rc;

struct ClonedClosuresState {
    closures: Vec<Closure>,
    bridges: HashMap<u32, Rc<RefCell<Value>>>,
    rc_to_cell_id: HashMap<usize, u32>,
    lexical_cells: Vec<Value>,
}

/// Deep-clone all closures and `env_cell_bridges`, remapping every `Rc<RefCell<Value>>`
/// by pointer identity so internal aliasing is preserved while external mutation cannot leak.
fn deep_clone_closures_and_bridges(
    closures: &[Closure],
    bridges: &HashMap<u32, Rc<RefCell<Value>>>,
    lexical_cells: &[Value],
) -> ClonedClosuresState {
    let mut rc_map: HashMap<usize, Rc<RefCell<Value>>> = HashMap::new();
    let mut remap = |rc: &Rc<RefCell<Value>>| -> Rc<RefCell<Value>> {
        let ptr = Rc::as_ptr(rc) as usize;
        if let Some(cloned) = rc_map.get(&ptr) {
            Rc::clone(cloned)
        } else {
            let fresh = Rc::new(RefCell::new(*rc.borrow()));
            rc_map.insert(ptr, Rc::clone(&fresh));
            fresh
        }
    };

    let cloned_closures: Vec<Closure> = closures
        .iter()
        .map(|c| {
            let mut cc = c.clone();
            cc.env.vars = c.env.vars.iter().map(|(s, rc)| (*s, remap(rc))).collect();
            cc
        })
        .collect();

    let mut cloned_cells = lexical_cells.to_vec();
    let mut cloned_bridges = HashMap::with_capacity(bridges.len());
    let mut cloned_rc_to_cell_id = HashMap::with_capacity(bridges.len());
    for (&cid, rc) in bridges {
        let fresh = remap(rc);
        if let Some(slot) = cloned_cells.get_mut(cid as usize) {
            *slot = *fresh.borrow();
        }
        cloned_rc_to_cell_id.insert(Rc::as_ptr(&fresh) as usize, cid);
        cloned_bridges.insert(cid, fresh);
    }

    ClonedClosuresState {
        closures: cloned_closures,
        bridges: cloned_bridges,
        rc_to_cell_id: cloned_rc_to_cell_id,
        lexical_cells: cloned_cells,
    }
}

/// Complete, isolated, reusable point-in-time snapshot of the entire `Vm` world.
/// Unlike `HeapSnapshot`, this captures CLOS classes, generic functions, macros,
/// reader macros, closed-over lexical `Rc<RefCell<Value>>` cells, foreign memory, and stdout.
#[derive(Clone)]
pub struct VmSnapshot {
    pub heap: HeapSnapshot,
    pub closures: Vec<Closure>,
    pub bytecode_chunks: Vec<BytecodeChunk>,
    pub classes: Vec<ClassMeta>,
    pub class_by_name: HashMap<SymbolId, ClassId>,
    pub class_id_by_object: HashMap<u32, ClassId>,
    pub generics: Vec<GenericFunction>,
    pub accessor_slots: HashMap<SymbolId, SymbolId>,
    pub deftypes: HashMap<SymbolId, Value>,
    pub setf_functions: HashMap<SymbolId, Value>,
    pub setf_expanders: HashMap<SymbolId, Value>,
    pub compiler_macros: HashMap<(bool, SymbolId), Value>,
    pub declared_ftypes: HashMap<SymbolId, crate::DeclaredFtype>,
    pub inline_hints: HashMap<SymbolId, bool>,
    pub inline_source_closures: HashMap<SymbolId, u32>,
    pub global_optimize: crate::OptimizePolicy,
    pub last_opt_notes: Vec<crate::OptimizationNote>,
    pub fn_opt_notes: HashMap<SymbolId, Vec<crate::OptimizationNote>>,
    pub docstrings: HashMap<(u64, u32), String>,
    pub logical_hosts: HashMap<String, Vec<(String, String)>>,
    pub package_values: Vec<Value>,
    pub reader_macros: HashMap<char, Value>,
    pub dispatch_reader_macros: HashMap<(char, char), Value>,
    pub native_closures: Vec<NativeClosure>,
    pub jit_native_closures: Vec<rucl_jit::JitNativeClosure>,
    pub foreign_buffers: Vec<(u64, Vec<u8>)>,
    pub next_foreign_addr: u64,
    pub lexical_cells: Vec<Value>,
    pub env_cell_bridges: HashMap<u32, Rc<RefCell<Value>>>,
    pub struct_accessors: HashMap<SymbolId, (ClassId, u16, bool)>,
    pub struct_predicates: HashMap<SymbolId, u32>,
    pub string_stream_modes: HashMap<u32, u8>,
    pub file_streams: HashMap<u32, (PathBuf, bool)>,
    pub file_stream_pathnames: HashMap<u32, Value>,
    pub closed_streams: HashSet<u64>,
    pub changed_instance_classes: HashMap<u32, ClassId>,
    pub source_table: SourceTable,
    pub xref: XrefIndex,
    pub finalizers: Vec<(Value, Value)>,
    pub stdout_capture: String,
    pub multiple_values: Vec<Value>,
    pub presentations: Vec<Value>,
    pub(crate) asdf_systems: HashMap<String, crate::asdf::AsdfSystemDef>,
    pub asdf_loaded: HashSet<String>,
    pub accelerated_pkgs: Vec<PackageId>,
}

/// Structural diff of one global symbol value between two `Vm` states.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SymbolChange {
    pub name: String,
    pub old_val: String,
    pub new_val: String,
}

/// Structural difference between the current `Vm` state and an earlier `VmSnapshot`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VmWorldDiff {
    pub changed_globals: Vec<SymbolChange>,
    pub changed_functions: Vec<String>,
    pub changed_classes: Vec<String>,
    pub changed_macros: Vec<String>,
    pub stdout_delta: String,
    pub cons_delta: isize,
    pub vector_delta: isize,
    pub hash_table_delta: isize,
    pub instance_delta: isize,
}

impl VmWorldDiff {
    pub fn is_empty(&self) -> bool {
        self.changed_globals.is_empty()
            && self.changed_functions.is_empty()
            && self.changed_classes.is_empty()
            && self.changed_macros.is_empty()
            && self.stdout_delta.is_empty()
            && self.cons_delta == 0
            && self.vector_delta == 0
            && self.hash_table_delta == 0
            && self.instance_delta == 0
    }

    pub fn format_summary(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(
            out,
            "World diff: {} global(s), {} function(s), {} class(es), {} macro(s), cons={:+}, vec={:+}, ht={:+}, inst={:+}",
            self.changed_globals.len(),
            self.changed_functions.len(),
            self.changed_classes.len(),
            self.changed_macros.len(),
            self.cons_delta,
            self.vector_delta,
            self.hash_table_delta,
            self.instance_delta
        );
        for g in &self.changed_globals {
            let _ = writeln!(out, "  global {}: {} -> {}", g.name, g.old_val, g.new_val);
        }
        for f in &self.changed_functions {
            let _ = writeln!(out, "  fn     {f}");
        }
        for c in &self.changed_classes {
            let _ = writeln!(out, "  class  {c}");
        }
        for m in &self.changed_macros {
            let _ = writeln!(out, "  macro  {m}");
        }
        if !self.stdout_delta.is_empty() {
            let _ = writeln!(out, "  stdout: {:?}", self.stdout_delta);
        }
        out
    }
}

/// Kind of event captured in a time-travel execution timeline.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum TimelineEventKind {
    Call,
    Return,
    VarWrite,
    HeapWrite,
    Output,
    Condition,
}

impl TimelineEventKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Call => "CALL",
            Self::Return => "RETURN",
            Self::VarWrite => "VAR-WRITE",
            Self::HeapWrite => "HEAP-WRITE",
            Self::Output => "OUTPUT",
            Self::Condition => "CONDITION",
        }
    }
}

/// One deterministic event along a recorded execution timeline (100% GC-safe String payloads).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimelineEvent {
    pub step: usize,
    pub depth: usize,
    pub kind: TimelineEventKind,
    pub fn_name: String,
    pub target: String,
    pub old_val: String,
    pub new_val: String,
    pub span: Option<SourceSpan>,
}

/// Periodic keyframe capturing the exact VM world after `step`.
#[derive(Clone)]
pub struct TimelineKeyframe {
    pub step: usize,
    pub snapshot: VmSnapshot,
}

/// Completed time-travel execution recording.
#[derive(Clone)]
pub struct RecordedTimeline {
    pub form_src: String,
    pub initial_snapshot: VmSnapshot,
    pub final_snapshot: VmSnapshot,
    pub events: Vec<TimelineEvent>,
    pub keyframes: Vec<TimelineKeyframe>,
    pub cursor_step: usize,
    pub result: Option<String>,
    pub error: Option<String>,
    pub stdout_delta: String,
}

/// Compact view returned after time-travel navigation (`goto`, `back`, `forward`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimelineCursorView {
    pub current_step: usize,
    pub total_steps: usize,
    pub event: Option<TimelineEvent>,
    pub call_stack: Vec<String>,
}

/// Summary of an active or newly completed timeline recording.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimelineRunResult {
    pub form_src: String,
    pub total_steps: usize,
    pub cursor_step: usize,
    pub result: Option<String>,
    pub error: Option<String>,
    pub stdout_delta: String,
}

/// Summary metadata for `Timeline`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimelineSummary {
    pub form_src: String,
    pub total_steps: usize,
    pub cursor_step: usize,
    pub result: Option<String>,
    pub error: Option<String>,
    pub keyframe_count: usize,
    pub call_count: usize,
    pub var_write_count: usize,
    pub heap_write_count: usize,
    pub condition_count: usize,
}

/// Behavioral comparison produced by `timeline_fork_and_replay`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplayComparison {
    pub branch_id: String,
    pub original_result: Option<String>,
    pub original_error: Option<String>,
    pub patched_result: Option<String>,
    pub patched_error: Option<String>,
    pub original_steps: usize,
    pub patched_steps: usize,
    pub first_divergence_step: Option<usize>,
    pub first_divergence_detail: Option<String>,
    pub world_diff: VmWorldDiff,
}

/// Saved speculative branch created by `timeline_fork_and_replay`.
#[derive(Clone)]
pub struct SpeculativeBranch {
    pub branch_id: String,
    pub patch_src: String,
    pub post_snapshot: VmSnapshot,
    pub comparison: ReplayComparison,
}

/// In-flight recording session state while `DEBUG_FLAG_RECORD` is active.
#[derive(Clone)]
pub(crate) struct ActiveRecording {
    pub stop_at_step: Option<usize>,
    pub depth: usize,
    pub next_step: usize,
    pub last_stdout_len: usize,
    pub capture_keyframes: bool,
    pub events: Vec<TimelineEvent>,
    pub keyframes: Vec<TimelineKeyframe>,
    pub record_pause_pending: bool,
}

/// Container stored on `Vm` owning snapshots, timelines, and speculative replay branches.
#[derive(Clone, Default)]
pub struct TimelineManager {
    pub vm_snapshots: HashMap<String, VmSnapshot>,
    pub active_timeline: Option<RecordedTimeline>,
    pub speculative_branches: HashMap<String, SpeculativeBranch>,
    pub(crate) next_branch_id: u64,
    pub(crate) active_recording: Option<ActiveRecording>,
    pub(crate) record_fn_stack: Vec<(String, usize)>,
}

fn should_capture_keyframe(step: usize) -> bool {
    if step <= 32 {
        true
    } else if step <= 512 {
        step.is_multiple_of(16)
    } else {
        step.is_multiple_of(128)
    }
}

fn is_noisy_builtin_name(name: &str) -> bool {
    matches!(
        name,
        "+" | "-"
            | "*"
            | "/"
            | "1+"
            | "1-"
            | "="
            | "/="
            | "<"
            | ">"
            | "<="
            | ">="
            | "EQ"
            | "EQL"
            | "EQUAL"
            | "EQUALP"
            | "NOT"
            | "NULL"
            | "CAR"
            | "CDR"
            | "FIRST"
            | "REST"
            | "CONS"
            | "LIST"
            | "CONSP"
            | "ATOM"
            | "SYMBOLP"
            | "NUMBERP"
            | "INTEGERP"
            | "ZEROP"
            | "PLUSP"
            | "MINUSP"
            | "LENGTH"
            | "AREF"
            | "SVREF"
            | "NTH"
            | "GETHASH"
            | "VALUES"
    )
}

impl Vm {
    /// Capture a complete, isolated, reusable `VmSnapshot` of the entire VM state.
    pub fn snapshot_vm(&self) -> VmSnapshot {
        let cloned = deep_clone_closures_and_bridges(
            &self.closures,
            &self.env_cell_bridges,
            &self.lexical_cells,
        );
        VmSnapshot {
            heap: self.heap.snapshot(),
            closures: cloned.closures,
            bytecode_chunks: self.bytecode_chunks.clone(),
            classes: self.classes.clone(),
            class_by_name: self.class_by_name.clone(),
            class_id_by_object: self.class_id_by_object.clone(),
            generics: self.generics.clone(),
            accessor_slots: self.accessor_slots.clone(),
            deftypes: self.deftypes.clone(),
            setf_functions: self.setf_functions.clone(),
            setf_expanders: self.setf_expanders.clone(),
            compiler_macros: self.compiler_macros.clone(),
            declared_ftypes: self.declared_ftypes.clone(),
            inline_hints: self.inline_hints.clone(),
            inline_source_closures: self.inline_source_closures.clone(),
            global_optimize: self.global_optimize,
            last_opt_notes: self.last_opt_notes.clone(),
            fn_opt_notes: self.fn_opt_notes.clone(),
            docstrings: self.docstrings.clone(),
            logical_hosts: self.logical_hosts.clone(),
            package_values: self.package_values.clone(),
            reader_macros: self.reader_macros.clone(),
            dispatch_reader_macros: self.dispatch_reader_macros.clone(),
            native_closures: self.native_closures.clone(),
            jit_native_closures: self.jit_native_closures.clone(),
            foreign_buffers: self.foreign_buffers.clone(),
            next_foreign_addr: self.next_foreign_addr,
            lexical_cells: cloned.lexical_cells,
            env_cell_bridges: cloned.bridges,
            struct_accessors: self.struct_accessors.clone(),
            struct_predicates: self.struct_predicates.clone(),
            string_stream_modes: self.string_stream_modes.clone(),
            file_streams: self.file_streams.clone(),
            file_stream_pathnames: self.file_stream_pathnames.clone(),
            closed_streams: self.closed_streams.clone(),
            changed_instance_classes: self.changed_instance_classes.clone(),
            source_table: self.source_table.clone(),
            xref: self.xref.clone(),
            finalizers: self.finalizers.clone(),
            stdout_capture: self.stdout_capture.clone(),
            multiple_values: self.multiple_values.clone(),
            presentations: self.presentations.clone(),
            asdf_systems: self.asdf_systems.clone(),
            asdf_loaded: self.asdf_loaded.clone(),
            accelerated_pkgs: self.accelerated_pkgs.clone(),
        }
    }

    /// Restore the VM world from `snap`, preserving isolation so `snap` remains reusable.
    pub fn restore_vm_snapshot(&mut self, snap: &VmSnapshot) {
        self.heap.rollback(snap.heap.clone());
        let cloned = deep_clone_closures_and_bridges(
            &snap.closures,
            &snap.env_cell_bridges,
            &snap.lexical_cells,
        );
        self.closures = cloned.closures;
        self.env_cell_bridges = cloned.bridges;
        self.rc_to_cell_id = cloned.rc_to_cell_id;
        self.lexical_cells = cloned.lexical_cells;

        self.bytecode_chunks.clone_from(&snap.bytecode_chunks);
        self.classes.clone_from(&snap.classes);
        self.class_by_name.clone_from(&snap.class_by_name);
        self.class_id_by_object.clone_from(&snap.class_id_by_object);
        self.generics.clone_from(&snap.generics);
        self.accessor_slots.clone_from(&snap.accessor_slots);
        self.deftypes.clone_from(&snap.deftypes);
        self.setf_functions.clone_from(&snap.setf_functions);
        self.setf_expanders.clone_from(&snap.setf_expanders);
        self.compiler_macros.clone_from(&snap.compiler_macros);
        self.declared_ftypes.clone_from(&snap.declared_ftypes);
        self.inline_hints.clone_from(&snap.inline_hints);
        self.inline_source_closures
            .clone_from(&snap.inline_source_closures);
        self.global_optimize = snap.global_optimize;
        self.last_opt_notes.clone_from(&snap.last_opt_notes);
        self.fn_opt_notes.clone_from(&snap.fn_opt_notes);
        self.docstrings.clone_from(&snap.docstrings);
        self.logical_hosts.clone_from(&snap.logical_hosts);
        self.package_values.clone_from(&snap.package_values);
        self.reader_macros.clone_from(&snap.reader_macros);
        self.dispatch_reader_macros
            .clone_from(&snap.dispatch_reader_macros);
        self.native_closures.clone_from(&snap.native_closures);
        self.jit_native_closures
            .clone_from(&snap.jit_native_closures);
        self.foreign_buffers.clone_from(&snap.foreign_buffers);
        self.next_foreign_addr = snap.next_foreign_addr;
        self.struct_accessors.clone_from(&snap.struct_accessors);
        self.struct_predicates.clone_from(&snap.struct_predicates);
        self.string_stream_modes
            .clone_from(&snap.string_stream_modes);
        self.file_streams.clone_from(&snap.file_streams);
        self.file_stream_pathnames
            .clone_from(&snap.file_stream_pathnames);
        self.closed_streams.clone_from(&snap.closed_streams);
        self.changed_instance_classes
            .clone_from(&snap.changed_instance_classes);
        self.source_table.clone_from(&snap.source_table);
        self.xref.clone_from(&snap.xref);
        self.finalizers.clone_from(&snap.finalizers);
        self.stdout_capture.clone_from(&snap.stdout_capture);
        self.multiple_values.clone_from(&snap.multiple_values);
        self.presentations.clone_from(&snap.presentations);
        self.asdf_systems.clone_from(&snap.asdf_systems);
        self.asdf_loaded.clone_from(&snap.asdf_loaded);
        self.accelerated_pkgs.clone_from(&snap.accelerated_pkgs);

        // Clear stale JIT descriptors and dynamic call stacks.
        self.jit_entries.clear();
        self.jit_arities.clear();
        self.jit_closure_bcs.clear();
        self.jit_closure_upval_meta.clear();
        self.jit_closure_upval_data.clear();
        self.jit_vec_descs.clear();
        self.jit_vec_fps.clear();
        self.jit_inst_descs.clear();
        self.bc_stack_pool.clear();
        self.active_catch_tags.clear();
        self.active_go_tags.clear();
        self.next_method_stack.clear();
        self.active_handler_case_types.clear();
        self.pending_restart_assoc = None;
        self.debug_unwinding = false;
        self.shared_lexical_cells.clear();
        self.shared_env_cells.clear();
        self.last_synced_cells.clear();
        self.last_synced_globals.clear();
        self.seen_globals_epoch = 0;
        self.seen_cells_epoch = 0;
        self.cached_core_image = None;
    }

    /// Compute structural world differences between current live VM and an earlier `VmSnapshot`.
    pub fn diff_against_snapshot(&self, snap: &VmSnapshot) -> VmWorldDiff {
        let mut diff = VmWorldDiff::default();
        let old_heap = snap.heap.heap();
        let old_sym_count = old_heap.symbols.symbol_count();
        let cur_sym_count = self.heap.symbols.symbol_count();

        for i in 0..cur_sym_count {
            let sid = SymbolId(i as u32);
            let cur_e = self.heap.symbols.get(sid);
            if cur_e.is_constant {
                continue;
            }
            let dname = self.symbol_display_name(sid);
            if i < old_sym_count {
                let old_e = old_heap.symbols.get(sid);
                let old_v = old_e.value;
                let cur_v = cur_e.value;
                let old_vs = if old_v == Value::UNBOUND {
                    "#<UNBOUND>".to_string()
                } else {
                    old_heap.prin1(old_v)
                };
                let cur_vs = if cur_v == Value::UNBOUND {
                    "#<UNBOUND>".to_string()
                } else {
                    self.heap.prin1(cur_v)
                };
                if old_vs != cur_vs {
                    diff.changed_globals.push(SymbolChange {
                        name: dname.clone(),
                        old_val: old_vs,
                        new_val: cur_vs,
                    });
                }

                if cur_e.is_macro != old_e.is_macro
                    || (cur_e.is_macro && cur_e.function != old_e.function)
                {
                    diff.changed_macros.push(dname);
                } else if !cur_e.is_macro && !old_e.is_macro && cur_e.function != old_e.function {
                    diff.changed_functions.push(dname);
                }
            } else {
                if cur_e.value != Value::UNBOUND {
                    diff.changed_globals.push(SymbolChange {
                        name: dname.clone(),
                        old_val: "#<UNBOUND>".to_string(),
                        new_val: self.heap.prin1(cur_e.value),
                    });
                }
                if cur_e.function != Value::UNBOUND {
                    if cur_e.is_macro {
                        diff.changed_macros.push(dname);
                    } else {
                        diff.changed_functions.push(dname);
                    }
                }
            }
        }

        // Check modified functions whose Closure/bytecode slot was updated or appended
        if self.classes.len() > snap.classes.len() {
            for cls in &self.classes[snap.classes.len()..] {
                diff.changed_classes
                    .push(self.symbol_display_name(cls.name));
            }
        } else {
            for (old_cls, cur_cls) in snap.classes.iter().zip(self.classes.iter()) {
                if old_cls.slots.len() != cur_cls.slots.len()
                    || old_cls.cpl != cur_cls.cpl
                {
                    diff.changed_classes
                        .push(self.symbol_display_name(cur_cls.name));
                }
            }
        }

        diff.stdout_delta = if let Some(suffix) = self.stdout_capture.strip_prefix(&snap.stdout_capture)
        {
            suffix.to_string()
        } else {
            self.stdout_capture.clone()
        };

        diff.cons_delta = self.heap.conses.total_cons_allocated as isize
            - old_heap.conses.total_cons_allocated as isize;
        diff.vector_delta =
            self.heap.vectors.live_len() as isize - old_heap.vectors.live_len() as isize;
        let old_ht = old_heap
            .hash_tables
            .len()
            .saturating_sub(old_heap.hash_table_free.len()) as isize;
        let cur_ht = self
            .heap
            .hash_tables
            .len()
            .saturating_sub(self.heap.hash_table_free.len()) as isize;
        diff.hash_table_delta = cur_ht - old_ht;
        let old_inst = old_heap
            .instances
            .len()
            .saturating_sub(old_heap.instance_free.len()) as isize;
        let cur_inst = self
            .heap
            .instances
            .len()
            .saturating_sub(self.heap.instance_free.len()) as isize;
        diff.instance_delta = cur_inst - old_inst;

        diff
    }

    /// Create a named, complete `VmSnapshot` for speculative branching / rollback.
    pub fn fork_world(&mut self, name: &str) {
        let snap = self.snapshot_vm();
        self.timeline_state
            .vm_snapshots
            .insert(name.to_string(), snap);
    }

    /// Roll back the VM to a named world snapshot (keeps the snapshot reusable).
    pub fn rollback_world(&mut self, name: &str) -> Result<(), String> {
        let snap = self
            .timeline_state
            .vm_snapshots
            .get(name)
            .cloned()
            .ok_or_else(|| format!("Unknown world snapshot '{name}'"))?;
        self.restore_vm_snapshot(&snap);
        Ok(())
    }

    /// Commit and drop a named world snapshot, keeping the current VM state.
    pub fn commit_world(&mut self, name: &str) -> Result<(), String> {
        if self.timeline_state.vm_snapshots.remove(name).is_some() {
            Ok(())
        } else {
            Err(format!("Unknown world snapshot '{name}'"))
        }
    }

    /// Compare current VM state against a named world snapshot without mutating either.
    pub fn diff_world(&self, name: &str) -> Result<VmWorldDiff, String> {
        let snap = self
            .timeline_state
            .vm_snapshots
            .get(name)
            .ok_or_else(|| format!("Unknown world snapshot '{name}'"))?;
        Ok(self.diff_against_snapshot(snap))
    }

    /// Access the currently recorded time-travel timeline, if any.
    pub fn timeline(&self) -> Option<&RecordedTimeline> {
        self.timeline_state.active_timeline.as_ref()
    }

    /// Summarize the active timeline (suitable for REPL, Lisp, and MCP queries).
    pub fn timeline_summary(&self) -> Option<TimelineSummary> {
        let tl = self.timeline_state.active_timeline.as_ref()?;
        let mut calls = 0;
        let mut vw = 0;
        let mut hw = 0;
        let mut cond = 0;
        for ev in &tl.events {
            match ev.kind {
                TimelineEventKind::Call => calls += 1,
                TimelineEventKind::VarWrite => vw += 1,
                TimelineEventKind::HeapWrite => hw += 1,
                TimelineEventKind::Condition => cond += 1,
                TimelineEventKind::Return | TimelineEventKind::Output => {}
            }
        }
        Some(TimelineSummary {
            form_src: tl.form_src.clone(),
            total_steps: tl.events.len(),
            cursor_step: tl.cursor_step,
            result: tl.result.clone(),
            error: tl.error.clone(),
            keyframe_count: tl.keyframes.len(),
            call_count: calls,
            var_write_count: vw,
            heap_write_count: hw,
            condition_count: cond,
        })
    }

    /// Compute the active call stack and span up to `step`.
    fn reconstruct_call_stack(events: &[TimelineEvent], step: usize) -> Vec<String> {
        let mut stack = Vec::new();
        for ev in events.iter().take_while(|e| e.step <= step) {
            match ev.kind {
                TimelineEventKind::Call => stack.push(ev.fn_name.clone()),
                TimelineEventKind::Return => {
                    stack.pop();
                }
                _ => {}
            }
        }
        stack
    }

    fn current_record_fn_name(&self) -> String {
        if let Some((name, _)) = self.timeline_state.record_fn_stack.last() {
            return name.clone();
        }
        if let Some(last) = self.live_frames.last() {
            match last {
                crate::LiveFrame::Tier0 { fn_name, .. } => return fn_name.clone(),
                crate::LiveFrame::Tier1Stack { stack_idx } => {
                    if let Some(st) = self.debug_bc_stacks.get(*stack_idx)
                        && let Some(bi) = st.cur_slot
                        && let Some(sym) = self.bytecode_chunks[bi as usize].name
                    {
                        return self.symbol_display_name(sym);
                    }
                }
            }
        }
        "<TOPLEVEL>".to_string()
    }

    fn current_record_span(&self) -> Option<SourceSpan> {
        if let Some(last) = self.live_frames.last() {
            if let crate::LiveFrame::Tier0 { span: Some(sp), .. } = last {
                return Some(*sp);
            }
        }
        None
    }

    #[inline]
    pub(crate) fn is_recording(&self) -> bool {
        (self.debug_flags & DEBUG_FLAG_RECORD) != 0 && self.timeline_state.active_recording.is_some()
    }

    /// Record any newly emitted `stdout_capture` bytes as a `TimelineEventKind::Output`.
    pub(crate) fn record_stdout_chunk(&mut self, chunk_str: &str) {
        if !self.is_recording() || chunk_str.is_empty() {
            return;
        }
        let fn_name = self.current_record_fn_name();
        let span = self.current_record_span();
        let new_len = self.stdout_capture.len();
        let (step, capture_kf) = {
            let Some(rec) = self.timeline_state.active_recording.as_mut() else {
                return;
            };
            let step = rec.next_step;
            rec.next_step += 1;
            rec.last_stdout_len = new_len;
            rec.events.push(TimelineEvent {
                step,
                depth: rec.depth,
                kind: TimelineEventKind::Output,
                fn_name,
                target: "*STANDARD-OUTPUT*".to_string(),
                old_val: String::new(),
                new_val: chunk_str.to_string(),
                span,
            });
            if rec.stop_at_step == Some(step) {
                rec.record_pause_pending = true;
            }
            (step, rec.capture_keyframes && should_capture_keyframe(step))
        };
        if capture_kf {
            let snap = self.snapshot_vm();
            if let Some(rec) = self.timeline_state.active_recording.as_mut() {
                rec.keyframes.push(TimelineKeyframe {
                    step,
                    snapshot: snap,
                });
            }
        }
    }

    pub(crate) fn push_timeline_event(
        &mut self,
        kind: TimelineEventKind,
        fn_name: String,
        target: String,
        old_val: String,
        new_val: String,
        span: Option<SourceSpan>,
    ) -> Result<(), ControlSignal> {
        let Some(mut rec) = self.timeline_state.active_recording.take() else {
            return Ok(());
        };
        if rec.record_pause_pending {
            self.timeline_state.active_recording = Some(rec);
            return Err(ControlSignal::TimeTravelPause);
        }
        let step = rec.next_step;
        rec.next_step += 1;
        rec.last_stdout_len = self.stdout_capture.len();
        rec.events.push(TimelineEvent {
            step,
            depth: rec.depth,
            kind,
            fn_name,
            target,
            old_val,
            new_val,
            span,
        });
        let hit_stop = rec.stop_at_step == Some(step);
        let need_kf = rec.capture_keyframes && should_capture_keyframe(step);
        self.timeline_state.active_recording = Some(rec);

        if need_kf {
            let snap = self.snapshot_vm();
            if let Some(r) = self.timeline_state.active_recording.as_mut() {
                r.keyframes.push(TimelineKeyframe {
                    step,
                    snapshot: snap,
                });
            }
        }
        if hit_stop {
            return Err(ControlSignal::TimeTravelPause);
        }
        Ok(())
    }

    pub(crate) fn record_call_enter(
        &mut self,
        fn_sym: Option<SymbolId>,
        raw_name: &str,
        args: &[Value],
    ) -> Result<bool, ControlSignal> {
        if !self.is_recording() {
            return Ok(false);
        }
        let name = fn_sym.map_or_else(
            || raw_name.to_string(),
            |s| self.symbol_display_name(s),
        );
        if is_noisy_builtin_name(self.heap.symbols.name(fn_sym.unwrap_or(SymbolId(0)))) && fn_sym.is_some()
        {
            return Ok(false);
        }
        let args_str = args
            .iter()
            .map(|&a| self.heap.prin1(a))
            .collect::<Vec<_>>()
            .join(" ");
        let span = self.current_record_span();
        self.timeline_state
            .record_fn_stack
            .push((name.clone(), 0));
        self.push_timeline_event(
            TimelineEventKind::Call,
            name.clone(),
            name,
            String::new(),
            format!("({args_str})"),
            span,
        )?;
        if let Some(rec) = self.timeline_state.active_recording.as_mut() {
            rec.depth += 1;
        }
        Ok(true)
    }

    pub(crate) fn record_call_exit(
        &mut self,
        entered: bool,
        fn_sym: Option<SymbolId>,
        raw_name: &str,
        res: &Result<Value, ControlSignal>,
    ) -> Result<(), ControlSignal> {
        if !entered || !self.is_recording() {
            return Ok(());
        }
        if matches!(res, Err(ControlSignal::TimeTravelPause)) {
            return Ok(());
        }
        let _ = self.timeline_state.record_fn_stack.pop();
        if let Some(rec) = self.timeline_state.active_recording.as_mut() {
            rec.depth = rec.depth.saturating_sub(1);
        }
        let name = fn_sym.map_or_else(
            || raw_name.to_string(),
            |s| self.symbol_display_name(s),
        );
        let new_val = match res {
            Ok(v) => self.heap.prin1(*v),
            Err(sig) => format!("UNWIND: {sig}"),
        };
        let span = self.current_record_span();
        self.push_timeline_event(
            TimelineEventKind::Return,
            name.clone(),
            name,
            String::new(),
            new_val,
            span,
        )
    }

    pub(crate) fn record_var_write(
        &mut self,
        target_name: String,
        old_val: Value,
        new_val: Value,
    ) -> Result<(), ControlSignal> {
        if !self.is_recording() {
            return Ok(());
        }
        let old_s = if old_val == Value::UNBOUND {
            "#<UNBOUND>".to_string()
        } else {
            self.heap.prin1(old_val)
        };
        let new_s = self.heap.prin1(new_val);
        let fn_name = self.current_record_fn_name();
        let span = self.current_record_span();
        self.push_timeline_event(
            TimelineEventKind::VarWrite,
            fn_name,
            target_name,
            old_s,
            new_s,
            span,
        )
    }

    pub(crate) fn record_heap_write(
        &mut self,
        target: String,
        old_val: Value,
        new_val: Value,
    ) -> Result<(), ControlSignal> {
        if !self.is_recording() {
            return Ok(());
        }
        let old_s = if old_val == Value::UNBOUND {
            "#<UNBOUND>".to_string()
        } else {
            self.heap.prin1(old_val)
        };
        let new_s = self.heap.prin1(new_val);
        let fn_name = self.current_record_fn_name();
        let span = self.current_record_span();
        self.push_timeline_event(
            TimelineEventKind::HeapWrite,
            fn_name,
            target,
            old_s,
            new_s,
            span,
        )
    }

    pub(crate) fn record_condition_event(
        &mut self,
        cond_type: &str,
        message: &str,
    ) {
        if !self.is_recording() {
            return;
        }
        let fn_name = self.current_record_fn_name();
        let span = self.current_record_span();
        let _ = self.push_timeline_event(
            TimelineEventKind::Condition,
            fn_name,
            cond_type.to_string(),
            String::new(),
            message.to_string(),
            span,
        );
    }

    pub(crate) fn record_bc_local_write(
        &mut self,
        cur_slot: Option<u32>,
        pc: u32,
        slot: u16,
        old_val: Value,
        new_val: Value,
    ) -> Result<(), ControlSignal> {
        let name = cur_slot
            .and_then(|bi| self.bytecode_chunks.get(bi as usize))
            .and_then(|c| c.debug_info.as_ref())
            .and_then(|d| {
                d.locals_at_pc(pc)
                    .into_iter()
                    .find(|v| v.slot == slot)
                    .map(|v| self.heap.symbols.name(v.name).to_string())
            })
            .unwrap_or_else(|| format!("LOCAL#{slot}"));
        self.record_var_write(name, old_val, new_val)
    }

    pub(crate) fn check_record_pause(&self) -> Result<(), ControlSignal> {
        if let Some(rec) = &self.timeline_state.active_recording
            && rec.record_pause_pending
        {
            return Err(ControlSignal::TimeTravelPause);
        }
        Ok(())
    }
}

struct RecordEvalOutcome {
    outcome: Result<Option<String>, String>,
    initial_snap: VmSnapshot,
    final_snap: VmSnapshot,
    events: Vec<TimelineEvent>,
    keyframes: Vec<TimelineKeyframe>,
    stdout_delta: String,
}

impl Vm {
    fn record_eval_inner(
        &mut self,
        src: &str,
        capture_keyframes: bool,
        stop_at_step: Option<usize>,
    ) -> RecordEvalOutcome {
        let initial_snap = self.snapshot_vm();
        let start_stdout_len = self.stdout_capture.len();

        let prev_flags = self.debug_flags;
        self.debug_flags = (prev_flags & !crate::DEBUG_FLAG_ON_ERROR) | DEBUG_FLAG_RECORD;
        self.timeline_state.record_fn_stack.clear();
        self.timeline_state.active_recording = Some(ActiveRecording {
            stop_at_step,
            depth: 0,
            next_step: 1,
            last_stdout_len: start_stdout_len,
            capture_keyframes,
            events: Vec::new(),
            keyframes: vec![TimelineKeyframe {
                step: 0,
                snapshot: initial_snap.clone(),
            }],
            record_pause_pending: false,
        });

        let eval_res = self.eval_str_in_source("<record>", src);

        let rec = self
            .timeline_state
            .active_recording
            .take()
            .expect("active recording present");
        self.timeline_state.record_fn_stack.clear();
        self.debug_flags = prev_flags;

        let stdout_delta = self
            .stdout_capture
            .get(start_stdout_len..)
            .unwrap_or("")
            .to_string();

        let outcome = match eval_res {
            Ok(val) => Ok(Some(self.heap.prin1(val))),
            Err(ControlSignal::TimeTravelPause) => Ok(None),
            Err(sig) => Err(sig.to_string()),
        };

        let mut keyframes = rec.keyframes;
        let final_snap = self.snapshot_vm();
        let final_step = rec.events.len();
        if capture_keyframes && !keyframes.iter().any(|k| k.step == final_step) {
            keyframes.push(TimelineKeyframe {
                step: final_step,
                snapshot: final_snap.clone(),
            });
        }

        RecordEvalOutcome {
            outcome,
            initial_snap,
            final_snap,
            events: rec.events,
            keyframes,
            stdout_delta,
        }
    }

    /// Execute `src` with deterministic time-travel recording enabled (`play-back`,
    /// `play-forward`, `reverse_watch`, `fork_and_replay`).
    pub fn record_eval(&mut self, src: &str) -> TimelineRunResult {
        let rec_out = self.record_eval_inner(src, true, None);
        let total_steps = rec_out.events.len();
        let (result, error) = match rec_out.outcome {
            Ok(r) => (r, None),
            Err(e) => (None, Some(e)),
        };
        let stdout_delta = rec_out.stdout_delta;
        let tl = RecordedTimeline {
            form_src: src.to_string(),
            initial_snapshot: rec_out.initial_snap,
            final_snapshot: rec_out.final_snap,
            events: rec_out.events,
            keyframes: rec_out.keyframes,
            cursor_step: total_steps,
            result: result.clone(),
            error: error.clone(),
            stdout_delta: stdout_delta.clone(),
        };
        self.timeline_state.active_timeline = Some(tl);
        TimelineRunResult {
            form_src: src.to_string(),
            total_steps,
            cursor_step: total_steps,
            result,
            error,
            stdout_delta,
        }
    }

    /// Deterministically jump the live VM to exact historical `step` (`0..=total_steps`).
    pub fn timeline_goto(&mut self, step: usize) -> Result<TimelineCursorView, String> {
        let (form_src, initial_snap, total_steps, kf_opt, event, call_stack) = {
            let tl = self
                .timeline_state
                .active_timeline
                .as_ref()
                .ok_or_else(|| "No recorded timeline active".to_string())?;
            let total = tl.events.len();
            if step > total {
                return Err(format!("Step {step} out of range 0..={total}"));
            }
            let kf_opt = tl
                .keyframes
                .iter()
                .find(|k| k.step == step)
                .map(|k| k.snapshot.clone());
            let event = if step == 0 {
                None
            } else {
                tl.events.get(step - 1).cloned()
            };
            let call_stack = Self::reconstruct_call_stack(&tl.events, step);
            (
                tl.form_src.clone(),
                tl.initial_snapshot.clone(),
                total,
                kf_opt,
                event,
                call_stack,
            )
        };

        if let Some(snap) = kf_opt {
            self.restore_vm_snapshot(&snap);
        } else {
            // Replay deterministically from step 0 until `stop_at_step == Some(step)`.
            self.restore_vm_snapshot(&initial_snap);
            let _ = self.record_eval_inner(&form_src, false, Some(step));
        }

        if let Some(tl) = self.timeline_state.active_timeline.as_mut() {
            tl.cursor_step = step;
        }
        Ok(TimelineCursorView {
            current_step: step,
            total_steps,
            event,
            call_stack,
        })
    }

    /// Play backward `steps` events from the current cursor step.
    pub fn timeline_step_back(&mut self, steps: usize) -> Result<TimelineCursorView, String> {
        let cur = self
            .timeline_state
            .active_timeline
            .as_ref()
            .ok_or_else(|| "No recorded timeline active".to_string())?
            .cursor_step;
        let target = cur.saturating_sub(steps);
        self.timeline_goto(target)
    }

    /// Play forward `steps` events from the current cursor step.
    pub fn timeline_step_forward(&mut self, steps: usize) -> Result<TimelineCursorView, String> {
        let tl = self
            .timeline_state
            .active_timeline
            .as_ref()
            .ok_or_else(|| "No recorded timeline active".to_string())?;
        let target = (tl.cursor_step + steps).min(tl.events.len());
        self.timeline_goto(target)
    }

    /// Step backward over a call at or before the current cursor step.
    pub fn timeline_step_back_over(&mut self) -> Result<TimelineCursorView, String> {
        let target = {
            let tl = self
                .timeline_state
                .active_timeline
                .as_ref()
                .ok_or_else(|| "No recorded timeline active".to_string())?;
            if tl.cursor_step == 0 {
                0
            } else {
                let cur_ev = &tl.events[tl.cursor_step - 1];
                if cur_ev.kind == TimelineEventKind::Return {
                    let target_depth = cur_ev.depth;
                    tl.events[..tl.cursor_step]
                        .iter()
                        .rev()
                        .find(|e| e.kind == TimelineEventKind::Call && e.depth == target_depth)
                        .map_or_else(|| tl.cursor_step.saturating_sub(1), |e| e.step.saturating_sub(1))
                } else {
                    tl.cursor_step.saturating_sub(1)
                }
            }
        };
        self.timeline_goto(target)
    }

    /// Step forward over a call at the current cursor step.
    pub fn timeline_step_forward_over(&mut self) -> Result<TimelineCursorView, String> {
        let target = {
            let tl = self
                .timeline_state
                .active_timeline
                .as_ref()
                .ok_or_else(|| "No recorded timeline active".to_string())?;
            let max = tl.events.len();
            if tl.cursor_step >= max {
                max
            } else {
                let next_ev = &tl.events[tl.cursor_step];
                if next_ev.kind == TimelineEventKind::Call {
                    let target_depth = next_ev.depth;
                    tl.events[tl.cursor_step..]
                        .iter()
                        .find(|e| e.kind == TimelineEventKind::Return && e.depth == target_depth)
                        .map_or(max, |e| e.step)
                } else {
                    (tl.cursor_step + 1).min(max)
                }
            }
        };
        self.timeline_goto(target)
    }

    /// Step back out of the enclosing call frame.
    pub fn timeline_step_back_out(&mut self) -> Result<TimelineCursorView, String> {
        let target = {
            let tl = self
                .timeline_state
                .active_timeline
                .as_ref()
                .ok_or_else(|| "No recorded timeline active".to_string())?;
            if tl.cursor_step == 0 {
                0
            } else {
                let cur_depth = tl.events[tl.cursor_step - 1].depth;
                if cur_depth == 0 {
                    0
                } else {
                    tl.events[..tl.cursor_step]
                        .iter()
                        .rev()
                        .find(|e| e.kind == TimelineEventKind::Call && e.depth < cur_depth)
                        .map_or(0, |e| e.step.saturating_sub(1))
                }
            }
        };
        self.timeline_goto(target)
    }

    /// Find all mutation events targeting `target_query` up to `from_step`, newest first.
    pub fn timeline_reverse_watch(
        &self,
        target_query: &str,
        from_step: Option<usize>,
    ) -> Vec<TimelineEvent> {
        let Some(tl) = self.timeline_state.active_timeline.as_ref() else {
            return Vec::new();
        };
        let limit = from_step.unwrap_or(tl.events.len());
        let q_up = target_query.trim().to_ascii_uppercase();
        tl.events
            .iter()
            .filter(|e| {
                e.step <= limit
                    && matches!(
                        e.kind,
                        TimelineEventKind::VarWrite | TimelineEventKind::HeapWrite
                    )
                    && (e.target.eq_ignore_ascii_case(&q_up)
                        || e.target.to_ascii_uppercase().contains(&q_up))
            })
            .rev()
            .cloned()
            .collect()
    }

    /// Speculatively fork from step 0, apply `patch_src`, replay the recorded computation,
    /// compute the first behavioral divergence + world diff, and store a branch WITHOUT
    /// mutating the live VM.
    pub fn timeline_fork_and_replay(
        &mut self,
        patch_src: &str,
        branch_name: Option<String>,
        replay_form_override: Option<String>,
    ) -> Result<ReplayComparison, String> {
        let (orig_form, initial_snap, orig_final_snap, orig_events, orig_result, orig_error) = {
            let tl = self
                .timeline_state
                .active_timeline
                .as_ref()
                .ok_or_else(|| "No recorded timeline active".to_string())?;
            (
                replay_form_override.unwrap_or_else(|| tl.form_src.clone()),
                tl.initial_snapshot.clone(),
                tl.final_snapshot.clone(),
                tl.events.clone(),
                tl.result.clone(),
                tl.error.clone(),
            )
        };

        let live_backup = self.snapshot_vm();
        self.restore_vm_snapshot(&initial_snap);

        if let Err(sig) = self.eval_str_in_source("<patch>", patch_src) {
            self.restore_vm_snapshot(&live_backup);
            return Err(format!("Patch evaluation failed: {sig}"));
        }

        let rec_out = self.record_eval_inner(&orig_form, false, None);
        let patched_events = rec_out.events;
        let patched_final_snap = rec_out.final_snap;
        let (patched_result, patched_error) = match rec_out.outcome {
            Ok(r) => (r, None),
            Err(e) => (None, Some(e)),
        };

        let mut first_div_step = None;
        let mut first_div_detail = None;
        for (o, p) in orig_events.iter().zip(patched_events.iter()) {
            if o.kind != p.kind
                || o.fn_name != p.fn_name
                || o.target != p.target
                || o.new_val != p.new_val
            {
                first_div_step = Some(o.step);
                first_div_detail = Some(format!(
                    "step {}: orig=[{} {} {} -> {}] vs patched=[{} {} {} -> {}]",
                    o.step,
                    o.kind.as_str(),
                    o.fn_name,
                    o.target,
                    o.new_val,
                    p.kind.as_str(),
                    p.fn_name,
                    p.target,
                    p.new_val
                ));
                break;
            }
        }
        if first_div_step.is_none() && orig_events.len() != patched_events.len() {
            let div = orig_events.len().min(patched_events.len()) + 1;
            first_div_step = Some(div);
            first_div_detail = Some(format!(
                "trace length diverged at step {div}: orig={} steps vs patched={} steps",
                orig_events.len(),
                patched_events.len()
            ));
        }

        let world_diff = self.diff_against_snapshot(&orig_final_snap);

        // Restore live VM cleanly before returning!
        self.restore_vm_snapshot(&live_backup);

        self.timeline_state.next_branch_id += 1;
        let bid = branch_name.unwrap_or_else(|| format!("branch-{}", self.timeline_state.next_branch_id));

        let comparison = ReplayComparison {
            branch_id: bid.clone(),
            original_result: orig_result,
            original_error: orig_error,
            patched_result,
            patched_error,
            original_steps: orig_events.len(),
            patched_steps: patched_events.len(),
            first_divergence_step: first_div_step,
            first_divergence_detail: first_div_detail,
            world_diff,
        };

        self.timeline_state.speculative_branches.insert(
            bid.clone(),
            SpeculativeBranch {
                branch_id: bid,
                patch_src: patch_src.to_string(),
                post_snapshot: patched_final_snap,
                comparison: comparison.clone(),
            },
        );

        Ok(comparison)
    }

    /// Commit a speculative replay branch into the live VM.
    pub fn commit_branch(&mut self, branch_id: &str) -> Result<(), String> {
        let branch = self
            .timeline_state
            .speculative_branches
            .remove(branch_id)
            .ok_or_else(|| format!("Unknown speculative branch '{branch_id}'"))?;
        self.restore_vm_snapshot(&branch.post_snapshot);
        Ok(())
    }

    /// Discard a speculative replay branch without modifying the live VM.
    pub fn discard_branch(&mut self, branch_id: &str) -> Result<(), String> {
        if self
            .timeline_state
            .speculative_branches
            .remove(branch_id)
            .is_some()
        {
            Ok(())
        } else {
            Err(format!("Unknown speculative branch '{branch_id}'"))
        }
    }
}
