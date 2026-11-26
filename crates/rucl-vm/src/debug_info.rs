//! Source-span tracking, macro-expansion provenance, bytecode debug metadata,
//! `rustc`-style multi-span diagnostics, and cross-reference (`SB-INTROSPECT`) indexing.

use crate::LambdaList;
use rucl_core::{ConsId, Heap, SymbolId, SymbolTable, Value};
use rucl_reader::Span;
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

/// Compact `Copy` source span stored in side tables so `Cons` remains 16 bytes.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct SourceSpan {
    pub file_id: u32,
    pub start: u32,
    pub end: u32,
    pub line: u32,
    pub col: u32,
    /// `0` = direct source; `> 0` indexes `SourceTable::macro_origins[origin_idx - 1]`.
    pub origin_idx: u32,
}

#[derive(Clone, Debug)]
pub struct SourceFile {
    pub id: u32,
    pub name: String,
    pub content: String,
}

/// Side-table mapping read cons forms and macro expansions to exact source locations.
#[derive(Clone, Debug, Default)]
pub struct SourceTable {
    pub files: Vec<SourceFile>,
    pub active_file_id: u32,
    pub cons_spans: HashMap<ConsId, SourceSpan>,
    pub closure_spans: HashMap<u32, SourceSpan>,
    pub macro_origins: Vec<(SymbolId, SourceSpan)>,
}

impl SourceTable {
    pub fn add_source(&mut self, name: impl Into<String>, content: impl Into<String>) -> u32 {
        let id = self.files.len() as u32;
        self.files.push(SourceFile {
            id,
            name: name.into(),
            content: content.into(),
        });
        self.active_file_id = id;
        id
    }

    pub fn record_read_span(&mut self, form: Value, span: Span) {
        if let Some(cid) = form.as_cons() {
            self.cons_spans.insert(
                cid,
                SourceSpan {
                    file_id: self.active_file_id,
                    start: span.start as u32,
                    end: span.end as u32,
                    line: span.line,
                    col: span.col,
                    origin_idx: 0,
                },
            );
        }
    }

    pub fn span_of(&self, form: Value) -> Option<SourceSpan> {
        form.as_cons().and_then(|cid| self.cons_spans.get(&cid).copied())
    }

    /// Propagate a macro call-site span onto newly allocated conses in `expanded`.
    pub fn propagate_macro_span(
        &mut self,
        heap: &Heap,
        call_form: Value,
        expanded: Value,
        macro_sym: SymbolId,
    ) {
        let Some(call_span) = self.span_of(call_form) else {
            return;
        };
        if !expanded.is_cons() {
            return;
        }
        self.macro_origins.push((macro_sym, call_span));
        let origin_idx = self.macro_origins.len() as u32;
        let derived_span = SourceSpan {
            origin_idx,
            ..call_span
        };

        let mut worklist = vec![expanded];
        let mut visited = HashSet::new();
        let mut steps = 0usize;
        while let Some(v) = worklist.pop() {
            if steps >= 4096 {
                break;
            }
            let Some(cid) = v.as_cons() else {
                continue;
            };
            if !visited.insert(cid) {
                continue;
            }
            steps += 1;
            self.cons_spans.entry(cid).or_insert(derived_span);
            let car = heap.conses.car(cid);
            let cdr = heap.conses.cdr(cid);
            if car.is_cons() {
                worklist.push(car);
            }
            if cdr.is_cons() {
                worklist.push(cdr);
            }
        }
    }

    /// Remap cons spans after minor GC promotes live nursery conses into `old`.
    pub fn clear_nursery_spans(&mut self) {
        self.cons_spans.retain(|cid, _| !cid.is_nursery);
    }

    pub fn file_name(&self, file_id: u32) -> &str {
        self.files
            .get(file_id as usize)
            .map_or("<unknown>", |f| f.name.as_str())
    }

    pub fn line_text(&self, file_id: u32, line: u32) -> Option<&str> {
        let file = self.files.get(file_id as usize)?;
        let idx = line.checked_sub(1)? as usize;
        file.content.lines().nth(idx)
    }

    /// Render a `rustc`-style diagnostic snippet with macro expansion origin notes.
    pub fn format_diagnostic(
        &self,
        span: SourceSpan,
        severity: &str,
        message: &str,
        symbols: &SymbolTable,
    ) -> String {
        let mut out = String::new();
        let _ = writeln!(out, "{severity}: {message}");
        self.push_span_snippet(&mut out, span, None);

        let mut cur_origin = span.origin_idx;
        let mut depth = 0u8;
        while cur_origin > 0 && depth < 8 {
            let Some(&(macro_sym, origin_span)) =
                self.macro_origins.get((cur_origin - 1) as usize)
            else {
                break;
            };
            let macro_name = symbols.name(macro_sym);
            let _ = writeln!(out, "note: in expansion of macro `{macro_name}`");
            self.push_span_snippet(&mut out, origin_span, None);
            cur_origin = origin_span.origin_idx;
            depth += 1;
        }
        out
    }

    fn push_span_snippet(&self, out: &mut String, span: SourceSpan, label: Option<&str>) {
        let fname = self.file_name(span.file_id);
        let line_no = span.line.max(1);
        let col_no = span.col.max(1);
        let _ = writeln!(out, "  --> {fname}:{line_no}:{col_no}");
        let Some(line_str) = self.line_text(span.file_id, line_no) else {
            return;
        };
        let gutter = line_no.to_string();
        let pad = " ".repeat(gutter.len());
        let _ = writeln!(out, "{pad} |");
        let _ = writeln!(out, "{gutter} | {line_str}");
        let caret_offset = (col_no as usize).saturating_sub(1).min(line_str.len());
        let span_len = span.end.saturating_sub(span.start) as usize;
        let caret_len = if span_len == 0 || caret_offset + span_len > line_str.len() {
            1
        } else {
            span_len.max(1)
        };
        let spaces = " ".repeat(caret_offset);
        let carets = "^".repeat(caret_len);
        if let Some(lbl) = label {
            let _ = writeln!(out, "{pad} | {spaces}{carets} {lbl}");
        } else {
            let _ = writeln!(out, "{pad} | {spaces}{carets}");
        }
    }
}

/// Lexical local variable debug descriptor for a `BytecodeChunk`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalVarDebug {
    pub slot: u16,
    pub name: SymbolId,
    pub is_boxed: bool,
    pub start_pc: u32,
    pub end_pc: u32,
}

/// Per-`BytecodeChunk` debug metadata: source spans, PC-to-span map, locals, arglist, and xref.
#[derive(Clone, Debug, Default)]
pub struct DebugInfo {
    pub source_span: Option<SourceSpan>,
    /// Run-length encoded `(start_pc, SourceSpan)` sorted by `start_pc`.
    pub pc_spans: Vec<(u32, SourceSpan)>,
    pub local_vars: Vec<LocalVarDebug>,
    pub arglist: Option<LambdaList>,
    pub calls: Vec<SymbolId>,
    pub special_reads: Vec<SymbolId>,
    pub special_writes: Vec<SymbolId>,
    pub macro_uses: Vec<SymbolId>,
}

impl DebugInfo {
    pub fn record_pc_span(pc_spans: &mut Vec<(u32, SourceSpan)>, pc: u32, span: SourceSpan) {
        if let Some((last_pc, last_span)) = pc_spans.last_mut() {
            if *last_pc == pc {
                *last_span = span;
                return;
            }
            if *last_span == span {
                return;
            }
        }
        pc_spans.push((pc, span));
    }

    pub fn span_for_pc(&self, pc: u32) -> Option<SourceSpan> {
        let idx = self.pc_spans.partition_point(|&(p, _)| p <= pc);
        if idx == 0 {
            self.source_span
        } else {
            Some(self.pc_spans[idx - 1].1)
        }
    }

    pub fn locals_at_pc(&self, pc: u32) -> Vec<&LocalVarDebug> {
        self.local_vars
            .iter()
            .filter(|v| v.start_pc <= pc && pc < v.end_pc)
            .collect()
    }

    pub fn remap_pcs(&mut self, old_to_new: &[u32]) {
        let map_pc = |pc: u32| -> u32 {
            if pc == u32::MAX {
                return u32::MAX;
            }
            let idx = (pc as usize).min(old_to_new.len().saturating_sub(1));
            old_to_new.get(idx).copied().unwrap_or(pc)
        };

        let mut remapped_spans: Vec<(u32, SourceSpan)> = Vec::with_capacity(self.pc_spans.len());
        for &(old_pc, span) in &self.pc_spans {
            let new_pc = map_pc(old_pc);
            Self::record_pc_span(&mut remapped_spans, new_pc, span);
        }
        self.pc_spans = remapped_spans;

        for lv in &mut self.local_vars {
            lv.start_pc = map_pc(lv.start_pc);
            lv.end_pc = map_pc(lv.end_pc);
        }
    }
}

/// Workspace-wide definition-source & cross-reference index (`SB-INTROSPECT`).
#[derive(Clone, Debug, Default)]
pub struct XrefIndex {
    /// `(kind, symbol)` -> definition `SourceSpan`: `0`=fn/macro, `1`=var, `2`=class/struct.
    pub def_spans: HashMap<(u8, SymbolId), SourceSpan>,
    pub callers_of: HashMap<SymbolId, Vec<SymbolId>>,
    pub fn_calls: HashMap<SymbolId, Vec<SymbolId>>,
    pub readers_of: HashMap<SymbolId, Vec<SymbolId>>,
    pub fn_reads: HashMap<SymbolId, Vec<SymbolId>>,
    pub writers_of: HashMap<SymbolId, Vec<SymbolId>>,
    pub fn_writes: HashMap<SymbolId, Vec<SymbolId>>,
    pub macro_users_of: HashMap<SymbolId, Vec<SymbolId>>,
    pub fn_macros: HashMap<SymbolId, Vec<SymbolId>>,
}

impl XrefIndex {
    pub fn record_def_span(&mut self, kind: u8, sym: SymbolId, span: SourceSpan) {
        self.def_spans.insert((kind, sym), span);
    }

    pub fn record_function_debug(&mut self, fn_sym: SymbolId, info: &DebugInfo) {
        Self::update_edges(
            fn_sym,
            &info.calls,
            &mut self.fn_calls,
            &mut self.callers_of,
        );
        Self::update_edges(
            fn_sym,
            &info.special_reads,
            &mut self.fn_reads,
            &mut self.readers_of,
        );
        Self::update_edges(
            fn_sym,
            &info.special_writes,
            &mut self.fn_writes,
            &mut self.writers_of,
        );
        Self::update_edges(
            fn_sym,
            &info.macro_uses,
            &mut self.fn_macros,
            &mut self.macro_users_of,
        );
    }

    fn update_edges(
        fn_sym: SymbolId,
        targets: &[SymbolId],
        forward: &mut HashMap<SymbolId, Vec<SymbolId>>,
        reverse: &mut HashMap<SymbolId, Vec<SymbolId>>,
    ) {
        if let Some(old_targets) = forward.remove(&fn_sym) {
            for target in old_targets {
                if let Some(list) = reverse.get_mut(&target) {
                    list.retain(|&s| s != fn_sym);
                }
            }
        }
        let mut dedup = Vec::with_capacity(targets.len());
        for &t in targets {
            if !dedup.contains(&t) {
                dedup.push(t);
            }
        }
        for &t in &dedup {
            let rev = reverse.entry(t).or_default();
            if !rev.contains(&fn_sym) {
                rev.push(fn_sym);
            }
        }
        forward.insert(fn_sym, dedup);
    }
}
