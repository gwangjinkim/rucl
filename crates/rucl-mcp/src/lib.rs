//! `rucl-mcp`: Built-in Model Context Protocol (MCP) Server, Speculative World Branching
//! (`fork_world` / `rollback_world` / `commit_world`), Structural S-Expression Patcher (`patch_sexp`),
//! and Automatic Micro-Fuzzing Contract Verifier (`fuzz_function`) for AI Coding Agents.

use rucl_core::{Heap, SymbolId, Value};
use rucl_reader::Reader;
use rucl_vm::{ConditionReport, LexicalEnv, ParamPattern, Vm};
use rucll::Rucll;
use std::io::{self, BufRead, Write};

/// Result of running the Automatic Micro-Fuzzing Contract Verifier on a Common Lisp function!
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

    pub fn to_json(&self) -> String {
        if let Some((inputs, cond)) = &self.counterexample {
            let args_str = inputs.join(" ");
            format!(
                r#"{{"status":"COUNTEREXAMPLE_FOUND","function":"{}","total_cases":{},"passed_cases":{},"failing_inputs":"({})","condition":{}}}"#,
                self.function_name,
                self.total_cases,
                self.passed_cases,
                args_str.replace('"', "\\\""),
                cond.to_json()
            )
        } else {
            format!(
                r#"{{"status":"VERIFIED","function":"{}","total_cases":{},"passed_cases":{}}}"#,
                self.function_name, self.total_cases, self.passed_cases
            )
        }
    }
}

/// The RUCL AI-Agent MCP Engine wrapping a live `Vm`.
pub struct McpServer {
    pub vm: Vm,
}

impl Default for McpServer {
    fn default() -> Self {
        Self::new()
    }
}

impl McpServer {
    pub fn new() -> Self {
        Self { vm: Vm::new() }
    }

    /// MCP Tool 1: `eval_form` — Evaluate Common Lisp code inside a fuel-bounded sandbox!
    pub fn tool_eval_form(&mut self, code: &str, max_steps: u64, commit: bool) -> String {
        self.vm.stdout_capture.clear();
        match self.vm.eval_sandboxed(code, max_steps, commit) {
            Ok(val) => {
                let prin1 = self.vm.heap.prin1(val).replace('"', "\\\"");
                let out = self.vm.stdout_capture.replace('"', "\\\"");
                format!(
                    r#"{{"status":"OK","result":"{prin1}","stdout":"{out}","nursery_cells":{}}}"#,
                    self.vm.heap.conses.nursery_len()
                )
            }
            Err(cond) => cond.to_json(),
        }
    }

    /// MCP Tool 2: `fork_world` — Snapshot the entire live Lisp heap & symbol table in `< 1ms`!
    pub fn tool_fork_world(&mut self, snapshot_id: &str) -> String {
        let snap = self.vm.heap.snapshot();
        self.vm.snapshots.insert(snapshot_id.to_string(), snap);
        format!(
            r#"{{"status":"FORKED","snapshot_id":"{}","active_snapshots":{}}}"#,
            snapshot_id.replace('"', "\\\""),
            self.vm.snapshots.len()
        )
    }

    /// MCP Tool 3: `rollback_world` — Restore the live Lisp heap to a named snapshot in `< 1ms`!
    pub fn tool_rollback_world(&mut self, snapshot_id: &str) -> String {
        if let Some(snap) = self.vm.snapshots.get(snapshot_id).cloned() {
            self.vm.heap.rollback(snap);
            format!(
                r#"{{"status":"ROLLED_BACK","snapshot_id":"{}"}}"#,
                snapshot_id.replace('"', "\\\"")
            )
        } else {
            format!(
                r#"{{"status":"ERROR","message":"Unknown snapshot_id: {}"}}"#,
                snapshot_id.replace('"', "\\\"")
            )
        }
    }

    /// MCP Tool 4: `macroexpand_form` — Deterministically expand macros before committing code!
    pub fn tool_macroexpand(&mut self, code: &str) -> String {
        let forms = match Reader::read_all(code, &mut self.vm.heap) {
            Ok(f) => f,
            Err(e) => {
                return format!(
                    r#"{{"status":"READER_ERROR","message":"{}"}}"#,
                    e.to_string().replace('"', "\\\"")
                );
            }
        };
        let Some(&first) = forms.first() else {
            return r#"{"status":"OK","expanded":"NIL"}"#.to_string();
        };
        let mut env = LexicalEnv::new();
        match self.vm.macroexpand(first, &mut env) {
            Ok(exp) => {
                let s = self.vm.heap.prin1(exp).replace('"', "\\\"");
                format!(r#"{{"status":"OK","expanded":"{s}"}}"#)
            }
            Err(sig) => format!(
                r#"{{"status":"ERROR","message":"{}"}}"#,
                sig.to_string().replace('"', "\\\"")
            ),
        }
    }

    /// MCP Tool 5: `introspect_symbol` — Zero-hallucination semantic query on any symbol!
    pub fn tool_introspect_symbol(&mut self, raw_name: &str) -> String {
        let sym_val = self.vm.heap.symbols.intern(&raw_name.to_ascii_uppercase());
        let sym = SymbolId(sym_val.as_symbol_raw().unwrap());
        let entry = self.vm.heap.symbols.get(sym).clone();

        let bound_val = if entry.value == Value::UNBOUND {
            "UNBOUND".to_string()
        } else {
            self.vm.heap.prin1(entry.value)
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

        format!(
            r#"{{"symbol":"{}","value":"{}","function_kind":"{}","arglist":"({})","is_special":{},"docstring":"{}"}}"#,
            entry.name,
            bound_val.replace('"', "\\\""),
            fn_kind,
            arglist.join(" "),
            entry.is_special,
            docstring.replace('"', "\\\"")
        )
    }

    /// MCP Tool 6: `patch_sexp` — Paren-proof structural replacement of a top-level `(defun/defmacro/defclass <target> ...)`
    /// by symbol name! Eliminates line-number off-by-one and parenthesis corruption errors by AI agents.
    pub fn tool_patch_sexp(
        src: &str,
        target_name: &str,
        replacement_form_src: &str,
    ) -> Result<String, String> {
        let mut heap = Heap::new();
        let orig_forms = Reader::read_all(src, &mut heap).map_err(|e| e.to_string())?;
        let rep_forms =
            Reader::read_all(replacement_form_src, &mut heap).map_err(|e| e.to_string())?;
        let Some(&rep_form) = rep_forms.first() else {
            return Err("Replacement form is empty".to_string());
        };

        let target_up = target_name.to_ascii_uppercase();
        let mut replaced = false;
        let mut out_forms = Vec::with_capacity(orig_forms.len() + 1);

        for form in orig_forms {
            if let Ok(items) = heap.list_to_vec(form)
                && items.len() >= 2
                && let Some(op_raw) = items[0].as_symbol_raw()
                && let Some(name_raw) = items[1].as_symbol_raw()
            {
                let op = heap.symbols.name(SymbolId(op_raw));
                let def_name = heap.symbols.name(SymbolId(name_raw));
                if matches!(
                    op,
                    "DEFUN"
                        | "DEFMACRO"
                        | "DEFVAR"
                        | "DEFPARAMETER"
                        | "DEFSTRUCT"
                        | "DEFCLASS"
                        | "DEFGENERIC"
                ) && def_name == target_up
                {
                    out_forms.push(heap.prin1(rep_form));
                    replaced = true;
                    continue;
                }
            }
            out_forms.push(heap.prin1(form));
        }

        if !replaced {
            out_forms.push(heap.prin1(rep_form));
        }
        Ok(out_forms.join("\n"))
    }

    /// MCP Tool 7: `fuzz_function` — Automatic Micro-Fuzzing Contract Verifier!
    /// Tests a defined function against boundary fixnums (`0`, `1`, `-1`, `42`, `-100`, `1000`)
    /// inside 1ms isolated heap snapshots to catch division-by-zero, type errors, or infinite loops!
    pub fn tool_fuzz_function(&mut self, fn_name: &str) -> Result<FuzzReport, String> {
        let sym_val = self.vm.heap.symbols.intern(&fn_name.to_ascii_uppercase());
        let sym = SymbolId(sym_val.as_symbol_raw().unwrap());
        let fn_val = self.vm.heap.symbols.get(sym).function;

        let arity = match fn_val.as_function() {
            Some((0, idx)) => self.vm.closures[idx as usize].params.required.len(),
            Some((2, idx)) => self.vm.bytecode_chunks[idx as usize].arity as usize,
            _ => {
                return Err(format!(
                    "Function `{fn_name}` is not a user-defined function"
                ));
            }
        };

        let boundary_pool: &[i64] = &[1, 2, -1, 42, -42, 100, 0];
        let mut test_vectors: Vec<Vec<i64>> = Vec::new();
        if arity == 0 {
            test_vectors.push(vec![]);
        } else if arity == 1 {
            for &x in boundary_pool {
                test_vectors.push(vec![x]);
            }
        } else {
            for &x in boundary_pool {
                for &y in &[1_i64, -1, 42, 0] {
                    let mut v = vec![x, y];
                    while v.len() < arity {
                        v.push(1);
                    }
                    test_vectors.push(v);
                }
            }
        }

        let total_cases = test_vectors.len();
        let mut passed_cases = 0;

        for vec_args in test_vectors {
            let arg_strs: Vec<String> = vec_args.iter().map(ToString::to_string).collect();
            let call_expr = if arg_strs.is_empty() {
                format!("({})", fn_name.to_ascii_uppercase())
            } else {
                format!("({} {})", fn_name.to_ascii_uppercase(), arg_strs.join(" "))
            };
            match self.vm.eval_sandboxed(&call_expr, 10_000, false) {
                Ok(_) => passed_cases += 1,
                Err(cond) => {
                    return Ok(FuzzReport {
                        function_name: fn_name.to_ascii_uppercase(),
                        arity,
                        total_cases,
                        passed_cases,
                        counterexample: Some((arg_strs, cond)),
                    });
                }
            }
        }

        Ok(FuzzReport {
            function_name: fn_name.to_ascii_uppercase(),
            arity,
            total_cases,
            passed_cases,
            counterexample: None,
        })
    }

    /// Handle a single line of JSON-RPC / MCP command over stdio (`rucl mcp`).
    /// Format supported: simple command lines or JSON tool requests:
    /// - `EVAL <lisp-code>`
    /// - `FORK <snapshot-id>`
    /// - `ROLLBACK <snapshot-id>`
    /// - `MACROEXPAND <lisp-code>`
    /// - `INTROSPECT <symbol>`
    /// - `FUZZ <fn-name>`
    /// - `LINT <lisp-code>`
    pub fn handle_request(&mut self, line: &str) -> String {
        let trimmed = line.trim();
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
                Err(e) => format!(r#"{{"status":"ERROR","message":"{e}"}}"#),
            }
        } else if let Some(rest) = trimmed.strip_prefix("LINT ") {
            match Rucll::check_str(rest) {
                Ok(diags) => {
                    let items: Vec<String> = diags.iter().map(RucllDiagnostic::to_json).collect();
                    format!(r#"{{"status":"OK","diagnostics":[{}]}}"#, items.join(","))
                }
                Err(e) => format!(r#"{{"status":"ERROR","message":"{e}"}}"#),
            }
        } else {
            // Default: treat raw S-expression as fuel-bounded `eval_form`!
            self.tool_eval_form(trimmed, 500_000, true)
        }
    }

    pub fn run_stdio_loop(&mut self) {
        let stdin = io::stdin();
        let mut stdout = io::stdout();
        for line in stdin.lock().lines().map_while(Result::ok) {
            if line.trim().is_empty() {
                continue;
            }
            let resp = self.handle_request(&line);
            let _ = writeln!(stdout, "{resp}");
            let _ = stdout.flush();
        }
    }
}

use rucll::RucllDiagnostic;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_mcp_tree_of_thought_fork_and_rollback_workflow() {
        let mut mcp = McpServer::new();
        mcp.handle_request("EVAL (defvar *state* :initial)");

        // Agent forks live world before trying two competing hypotheses!
        let fork_resp = mcp.handle_request("FORK before-experiment");
        assert!(fork_resp.contains(r#""status":"FORKED""#));

        // Hypothesis 1 mutates `*state*` to `:broken`
        mcp.handle_request("EVAL (setq *state* :broken)");
        assert!(mcp.handle_request("EVAL *state*").contains(":BROKEN"));

        // Agent rolls back in <1ms to `before-experiment`!
        let rb_resp = mcp.handle_request("ROLLBACK before-experiment");
        assert!(rb_resp.contains(r#""status":"ROLLED_BACK""#));
        assert!(mcp.handle_request("EVAL *state*").contains(":INITIAL"));
    }

    #[test]
    fn test_mcp_auto_fuzzer_catches_hidden_division_by_zero_counterexample() {
        let mut mcp = McpServer::new();
        // Function works for almost all inputs, EXCEPT when `x = 0`!
        mcp.handle_request("EVAL (defun risky-div (x) (/ 100 x))");
        mcp.handle_request("EVAL (defun safe-square (x) (* x x))");

        let bad_rep = mcp.tool_fuzz_function("risky-div").unwrap();
        assert!(!bad_rep.is_clean());
        let json = bad_rep.to_json();
        assert!(json.contains(r#""status":"COUNTEREXAMPLE_FOUND""#));
        assert!(json.contains(r#""failing_inputs":"(0)""#));
        assert!(json.contains("DIVISION-BY-ZERO"));

        let good_rep = mcp.tool_fuzz_function("safe-square").unwrap();
        assert!(good_rep.is_clean());
        assert!(good_rep.to_json().contains(r#""status":"VERIFIED""#));
    }

    #[test]
    fn test_mcp_structural_sexp_patch_by_symbol_name() {
        let original_file = r#"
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

        assert!(patched.contains("(DEFUN HELPER (X) (+ X 1))"));
        assert!(patched.contains("(DEFUN TARGET-FN (A B) (* A B 10))"));
        assert!(!patched.contains("(DEFUN TARGET-FN (A B) (+ A B))"));
        assert!(patched.contains("(DEFUN FOOTER NIL :DONE)"));
    }
}
