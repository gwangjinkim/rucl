//! `rucll`: The Clippy-Grade Static Linter, `FORMAT` Arity Checker,
//! Performance Analyzer, and Deterministic S-Expression Auto-Fixer (`--fix`) for RUCL.

use rucl_core::{Heap, SymbolId, Tag, Value};
use rucl_reader::Reader;
use std::collections::HashMap;
use std::fmt;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Severity {
    Deny,
    Warn,
    Hint,
}

impl fmt::Display for Severity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Deny => write!(f, "error"),
            Self::Warn => write!(f, "warning"),
            Self::Hint => write!(f, "hint"),
        }
    }
}

/// A Clippy-style diagnostic with an optional S-expression auto-fix (`suggested_fix`)!
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RucllDiagnostic {
    pub code: &'static str,
    pub severity: Severity,
    pub message: String,
    pub offending_form: String,
    pub suggested_fix: Option<String>,
}

impl fmt::Display for RucllDiagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "{}[{}]: {}", self.severity, self.code, self.message)?;
        writeln!(f, "  | {}", self.offending_form)?;
        if let Some(fix) = &self.suggested_fix {
            writeln!(f, "  = help: replace with: `{fix}`")?;
        }
        Ok(())
    }
}

impl RucllDiagnostic {
    pub fn to_json(&self) -> String {
        let fix = self
            .suggested_fix
            .as_deref()
            .unwrap_or("")
            .replace('"', "\\\"");
        format!(
            r#"{{"severity":"{}","code":"{}","message":"{}","form":"{}","fix":"{}"}}"#,
            self.severity,
            self.code,
            self.message.replace('"', "\\\""),
            self.offending_form.replace('"', "\\\""),
            fix
        )
    }
}

pub struct Rucll;

impl Rucll {
    /// Run all `rucll` static lints on a Common Lisp source string.
    pub fn check_str(src: &str) -> Result<Vec<RucllDiagnostic>, String> {
        let mut heap = Heap::new();
        let forms = Reader::read_all(src, &mut heap).map_err(|e| e.to_string())?;
        let mut diags = Vec::new();
        for form in forms {
            Self::lint_form(form, &heap, false, &mut diags);
        }
        Ok(diags)
    }

    /// Run all static lints PLUS live-VM-aware symbol existence (`L006`) and arity (`L007`) checks.
    /// `lookup_fn` maps a symbol name to `Some((min_arity, max_arity))` if defined in the VM.
    pub fn lint_with_env<F>(src: &str, lookup_fn: F) -> Result<Vec<RucllDiagnostic>, String>
    where
        F: Fn(&str) -> Option<(usize, Option<usize>)>,
    {
        let mut heap = Heap::new();
        let forms = Reader::read_all(src, &mut heap).map_err(|e| e.to_string())?;
        let mut diags = Vec::new();
        let mut env_defs: HashMap<String, (usize, Option<usize>)> = HashMap::new();
        for &form in &forms {
            Self::collect_toplevel_defs(form, &heap, &mut env_defs);
        }
        for &form in &forms {
            Self::lint_form(form, &heap, false, &mut diags);
            Self::lint_env_expr(form, &heap, &env_defs, &lookup_fn, &mut diags);
        }
        Ok(diags)
    }

    fn arity_from_lambda_list(ll_val: Value, heap: &Heap) -> (usize, Option<usize>) {
        let Ok(params) = heap.list_to_vec(ll_val) else {
            return (0, None);
        };
        let mut min_a = 0usize;
        let mut max_a = Some(0usize);
        let mut mode = 0u8; // 0=req, 1=opt, 2=rest/key/aux
        for p in params {
            if let Some(sr) = p.as_symbol_raw() {
                let name = heap.symbols.name(SymbolId(sr));
                match name {
                    "&OPTIONAL" => {
                        mode = 1;
                        continue;
                    }
                    "&REST" | "&BODY" | "&KEY" | "&ALLOW-OTHER-KEYS" => {
                        max_a = None;
                        mode = 2;
                        continue;
                    }
                    "&AUX" => {
                        mode = 2;
                        continue;
                    }
                    _ => {}
                }
            }
            match mode {
                0 => {
                    min_a += 1;
                    if let Some(m) = max_a.as_mut() {
                        *m += 1;
                    }
                }
                1 => {
                    if let Some(m) = max_a.as_mut() {
                        *m += 1;
                    }
                }
                _ => {}
            }
        }
        (min_a, max_a)
    }

    fn collect_toplevel_defs(
        form: Value,
        heap: &Heap,
        defs: &mut HashMap<String, (usize, Option<usize>)>,
    ) {
        let Ok(items) = heap.list_to_vec(form) else {
            return;
        };
        if items.len() < 3 {
            return;
        }
        let Some(head_raw) = items[0].as_symbol_raw() else {
            return;
        };
        let op = heap.symbols.name(SymbolId(head_raw));
        if matches!(op, "DEFUN" | "DEFMACRO")
            && let Some(name_raw) = items[1].as_symbol_raw()
        {
            let fname = heap.symbols.name(SymbolId(name_raw)).to_string();
            let arity = Self::arity_from_lambda_list(items[2], heap);
            defs.insert(fname, arity);
        } else if op == "DEFGENERIC"
            && let Some(name_raw) = items[1].as_symbol_raw()
        {
            let fname = heap.symbols.name(SymbolId(name_raw)).to_string();
            let arity = Self::arity_from_lambda_list(items[2], heap);
            defs.insert(fname, arity);
        } else if op == "PROGN" {
            for &sub in &items[1..] {
                Self::collect_toplevel_defs(sub, heap, defs);
            }
        }
    }

    fn lint_env_expr<F>(
        form: Value,
        heap: &Heap,
        local_fns: &HashMap<String, (usize, Option<usize>)>,
        lookup_fn: &F,
        diags: &mut Vec<RucllDiagnostic>,
    ) where
        F: Fn(&str) -> Option<(usize, Option<usize>)>,
    {
        let Ok(items) = heap.list_to_vec(form) else {
            return;
        };
        if items.is_empty() {
            return;
        }
        let Some(head_raw) = items[0].as_symbol_raw() else {
            return;
        };
        let head_sym = SymbolId(head_raw);
        if heap.symbols.is_keyword(head_sym) {
            return;
        }
        let op = heap.symbols.name(head_sym);

        match op {
            "QUOTE" | "FUNCTION" | "DECLARE" | "DECLAIM" | "PROCLAIM" | "DEFPACKAGE"
            | "IN-PACKAGE" | "DEFVAR" | "DEFPARAMETER" | "DEFCONSTANT" | "DEFCLASS"
            | "DEFSTRUCT" | "DEFTYPE" | "DEFINE-CONDITION" | "DEFGENERIC" | "LOOP" | "GO" => {}
            "DEFUN" | "DEFMACRO" | "DEFMETHOD" => {
                if let Some((idx, _)) = items
                    .iter()
                    .enumerate()
                    .skip(2)
                    .find(|(_, v)| v.is_nil() || v.is_cons())
                {
                    for &sub in &items[idx + 1..] {
                        Self::lint_env_expr(sub, heap, local_fns, lookup_fn, diags);
                    }
                }
            }
            "LAMBDA" => {
                if items.len() >= 3 {
                    for &sub in &items[2..] {
                        Self::lint_env_expr(sub, heap, local_fns, lookup_fn, diags);
                    }
                }
            }
            "LET" | "LET*" | "DO" | "DO*" | "DOLIST" | "DOTIMES" => {
                if let Some(&bindings) = items.get(1)
                    && let Ok(blist) = heap.list_to_vec(bindings)
                {
                    for b in blist {
                        if let Ok(pair) = heap.list_to_vec(b) {
                            for &expr in pair.iter().skip(1) {
                                Self::lint_env_expr(expr, heap, local_fns, lookup_fn, diags);
                            }
                        }
                    }
                }
                for &sub in items.iter().skip(2) {
                    Self::lint_env_expr(sub, heap, local_fns, lookup_fn, diags);
                }
            }
            "FLET" | "LABELS" | "MACROLET" => {
                let mut inner = local_fns.clone();
                let mut def_bodies = Vec::new();
                if let Some(&defs) = items.get(1)
                    && let Ok(dlist) = heap.list_to_vec(defs)
                {
                    for d in dlist {
                        if let Ok(parts) = heap.list_to_vec(d)
                            && parts.len() >= 2
                            && let Some(sr) = parts[0].as_symbol_raw()
                        {
                            let fname = heap.symbols.name(SymbolId(sr)).to_string();
                            let arity = Self::arity_from_lambda_list(parts[1], heap);
                            inner.insert(fname, arity);
                            def_bodies.push(parts);
                        }
                    }
                }
                let body_env = if op == "FLET" { local_fns } else { &inner };
                for parts in def_bodies {
                    for &sub in parts.iter().skip(2) {
                        Self::lint_env_expr(sub, heap, body_env, lookup_fn, diags);
                    }
                }
                for &sub in items.iter().skip(2) {
                    Self::lint_env_expr(sub, heap, &inner, lookup_fn, diags);
                }
            }
            "COND" => {
                for &clause in &items[1..] {
                    if let Ok(c_items) = heap.list_to_vec(clause) {
                        for sub in c_items {
                            Self::lint_env_expr(sub, heap, local_fns, lookup_fn, diags);
                        }
                    }
                }
            }
            "CASE" | "ECASE" | "TYPECASE" | "ETYPECASE" | "CTYPECASE" => {
                if let Some(&keyform) = items.get(1) {
                    Self::lint_env_expr(keyform, heap, local_fns, lookup_fn, diags);
                }
                for &clause in items.iter().skip(2) {
                    if let Ok(c_items) = heap.list_to_vec(clause) {
                        for &sub in c_items.iter().skip(1) {
                            Self::lint_env_expr(sub, heap, local_fns, lookup_fn, diags);
                        }
                    }
                }
            }
            "SETQ" | "PSETQ" => {
                for pair in items[1..].chunks(2) {
                    if pair.len() == 2 {
                        Self::lint_env_expr(pair[1], heap, local_fns, lookup_fn, diags);
                    }
                }
            }
            "HANDLER-CASE" | "RESTART-CASE" => {
                if let Some(&expr) = items.get(1) {
                    Self::lint_env_expr(expr, heap, local_fns, lookup_fn, diags);
                }
                for &clause in items.iter().skip(2) {
                    if let Ok(c_items) = heap.list_to_vec(clause) {
                        for &sub in c_items.iter().skip(2) {
                            Self::lint_env_expr(sub, heap, local_fns, lookup_fn, diags);
                        }
                    }
                }
            }
            "TAGBODY" => {
                for &sub in &items[1..] {
                    if sub.is_cons() {
                        Self::lint_env_expr(sub, heap, local_fns, lookup_fn, diags);
                    }
                }
            }
            _ => {
                let arity_opt = local_fns.get(op).copied().or_else(|| lookup_fn(op));
                let provided = items.len() - 1;
                match arity_opt {
                    None => {
                        diags.push(RucllDiagnostic {
                            code: "L006",
                            severity: Severity::Warn,
                            message: format!("call to undefined function `{op}`"),
                            offending_form: heap.prin1(form),
                            suggested_fix: None,
                        });
                    }
                    Some((min_a, max_a)) => {
                        let too_few = provided < min_a;
                        let too_many = max_a.is_some_and(|mx| provided > mx);
                        if too_few || too_many {
                            let expected = match max_a {
                                Some(mx) if mx == min_a => format!("{min_a}"),
                                Some(mx) => format!("{min_a}..={mx}"),
                                None => format!("at least {min_a}"),
                            };
                            diags.push(RucllDiagnostic {
                                code: "L007",
                                severity: Severity::Warn,
                                message: format!(
                                    "wrong number of arguments in call to `{op}`: expected {expected}, got {provided}"
                                ),
                                offending_form: heap.prin1(form),
                                suggested_fix: None,
                            });
                        }
                    }
                }
                let skip = usize::from(matches!(op, "BLOCK" | "RETURN-FROM"));
                for &sub in items.iter().skip(1 + skip) {
                    Self::lint_env_expr(sub, heap, local_fns, lookup_fn, diags);
                }
            }
        }
    }

    /// Recursively inspect S-expressions and return an auto-fixed S-expression string (`--fix`)!
    pub fn fix_str(src: &str) -> Result<(String, Vec<RucllDiagnostic>), String> {
        let mut heap = Heap::new();
        let forms = Reader::read_all(src, &mut heap).map_err(|e| e.to_string())?;
        let mut diags = Vec::new();
        let mut fixed_forms = Vec::new();
        for form in forms {
            Self::lint_form(form, &heap, false, &mut diags);
            let fixed = Self::rewrite_form(form, &mut heap);
            fixed_forms.push(heap.prin1(fixed));
        }
        Ok((fixed_forms.join("\n"), diags))
    }

    fn lint_form(form: Value, heap: &Heap, inside_loop: bool, diags: &mut Vec<RucllDiagnostic>) {
        let Ok(items) = heap.list_to_vec(form) else {
            return;
        };
        if items.is_empty() {
            return;
        }

        let Some(head_raw) = items[0].as_symbol_raw() else {
            for &sub in &items {
                Self::lint_form(sub, heap, inside_loop, diags);
            }
            return;
        };
        let op = heap.symbols.name(SymbolId(head_raw));

        // 1. `rucll::redundant-progn`: `(if test (progn a b) nil)` -> `(when test a b)`
        if op == "IF" && (items.len() == 3 || (items.len() == 4 && items[3].is_nil())) {
            if let Ok(then_items) = heap.list_to_vec(items[2]) {
                if then_items
                    .first()
                    .and_then(|v| v.as_symbol_raw())
                    .is_some_and(|s| heap.symbols.name(SymbolId(s)) == "PROGN")
                {
                    let body_strs: Vec<String> =
                        then_items[1..].iter().map(|&v| heap.prin1(v)).collect();
                    let fix = format!("(WHEN {} {})", heap.prin1(items[1]), body_strs.join(" "));
                    diags.push(RucllDiagnostic {
                        code: "rucll::redundant-progn",
                        severity: Severity::Warn,
                        message: "single-branch `IF` wrapping `PROGN` can be simplified to `WHEN`"
                            .to_string(),
                        offending_form: heap.prin1(form),
                        suggested_fix: Some(fix),
                    });
                }
            }
        }

        // 2. `rucll::eq-on-number`: `(eq x 42)` or `(eq 42 x)`
        if op == "EQ" && items.len() == 3 {
            let is_num =
                |v: Value| matches!(v.tag(), Tag::Fixnum | Tag::SingleFloat | Tag::HeapNumber);
            if is_num(items[1]) || is_num(items[2]) {
                let fix = format!("(EQL {} {})", heap.prin1(items[1]), heap.prin1(items[2]));
                diags.push(RucllDiagnostic {
                    code: "rucll::eq-on-number",
                    severity: Severity::Warn,
                    message: "`EQ` on numbers has undefined behavior in portable ANSI Common Lisp; use `EQL` or `=`"
                        .to_string(),
                    offending_form: heap.prin1(form),
                    suggested_fix: Some(fix),
                });
            }
        }

        // 3. `rucll::missing-earmuffs`: `(defvar foo 1)` without `*foo*`
        if (op == "DEFVAR" || op == "DEFPARAMETER") && items.len() >= 2 {
            if let Some(var_raw) = items[1].as_symbol_raw() {
                let vname = heap.symbols.name(SymbolId(var_raw));
                if !(vname.starts_with('*') && vname.ends_with('*') && vname.len() >= 3) {
                    let fix_name = format!("*{vname}*");
                    diags.push(RucllDiagnostic {
                        code: "rucll::missing-earmuffs",
                        severity: Severity::Warn,
                        message: format!(
                            "special (dynamic) variable `{vname}` lacks `*earmuffs*`, which risks silently shadowing lexical bindings"
                        ),
                        offending_form: heap.prin1(form),
                        suggested_fix: Some(fix_name),
                    });
                }
            }
        }

        // 4. `rucll::format-directive-arity`: Check `(format dest "control" args...)`
        if op == "FORMAT" && items.len() >= 3 {
            if let Some(ctrl) = heap.get_str(items[2]) {
                let expected = Self::count_format_directives(&ctrl);
                let provided = items.len() - 3;
                if expected != provided {
                    diags.push(RucllDiagnostic {
                        code: "rucll::format-directive-arity",
                        severity: Severity::Deny,
                        message: format!(
                            "`FORMAT` control string {:?} expects {expected} argument(s), but {provided} were provided",
                            ctrl
                        ),
                        offending_form: heap.prin1(form),
                        suggested_fix: None,
                    });
                }
            }
        }

        // 5. `rucll::o-n2-append-in-loop`: `(setq acc (append acc (list x)))` inside a loop!
        if inside_loop && op == "SETQ" && items.len() == 3 {
            if let Some(target_sym) = items[1].as_symbol_raw() {
                if let Ok(rhs_items) = heap.list_to_vec(items[2]) {
                    if rhs_items.len() == 3
                        && rhs_items[0]
                            .as_symbol_raw()
                            .is_some_and(|s| heap.symbols.name(SymbolId(s)) == "APPEND")
                        && rhs_items[1].as_symbol_raw() == Some(target_sym)
                    {
                        let vname = heap.symbols.name(SymbolId(target_sym));
                        diags.push(RucllDiagnostic {
                            code: "rucll::o-n2-append-in-loop",
                            severity: Severity::Warn,
                            message: format!(
                                "O(N^2) list allocation `(SETQ {vname} (APPEND {vname} ...))` inside loop; accumulate with `CONS`/`PUSH` and `NREVERSE` at loop exit"
                            ),
                            offending_form: heap.prin1(form),
                            suggested_fix: None,
                        });
                    }
                }
            }
        }

        let next_in_loop =
            inside_loop || matches!(op, "DOLIST" | "DOTIMES" | "LOOP" | "DO" | "DO*" | "TAGBODY");
        for &sub in &items[1..] {
            Self::lint_form(sub, heap, next_in_loop, diags);
        }
    }

    fn rewrite_form(form: Value, heap: &mut Heap) -> Value {
        let Ok(items) = heap.list_to_vec(form) else {
            return form;
        };
        if items.is_empty() {
            return form;
        }
        let rewritten_children: Vec<Value> = items
            .into_iter()
            .map(|c| Self::rewrite_form(c, heap))
            .collect();

        if let Some(head_raw) = rewritten_children[0].as_symbol_raw() {
            let op = heap.symbols.name(SymbolId(head_raw)).to_string();

            // Auto-fix `(if test (progn a b) nil)` -> `(when test a b)`
            if op == "IF"
                && (rewritten_children.len() == 3
                    || (rewritten_children.len() == 4 && rewritten_children[3].is_nil()))
            {
                if let Ok(then_items) = heap.list_to_vec(rewritten_children[2]) {
                    if then_items
                        .first()
                        .and_then(|v| v.as_symbol_raw())
                        .is_some_and(|s| heap.symbols.name(SymbolId(s)) == "PROGN")
                    {
                        let when_sym = heap.symbols.intern_cl("WHEN");
                        let mut new_form = Vec::with_capacity(then_items.len() + 1);
                        new_form.push(when_sym);
                        new_form.push(rewritten_children[1]);
                        new_form.extend_from_slice(&then_items[1..]);
                        return heap.list(&new_form);
                    }
                }
            }

            // Auto-fix `(eq x 42)` -> `(eql x 42)`
            if op == "EQ" && rewritten_children.len() == 3 {
                let is_num =
                    |v: Value| matches!(v.tag(), Tag::Fixnum | Tag::SingleFloat | Tag::HeapNumber);
                if is_num(rewritten_children[1]) || is_num(rewritten_children[2]) {
                    let eql_sym = heap.symbols.intern_cl("EQL");
                    return heap.list(&[eql_sym, rewritten_children[1], rewritten_children[2]]);
                }
            }
        }

        heap.list(&rewritten_children)
    }

    fn count_format_directives(ctrl: &str) -> usize {
        let mut chars = ctrl.chars();
        let mut count = 0;
        while let Some(c) = chars.next() {
            if c == '~' {
                if let Some(d) = chars.next() {
                    if matches!(
                        d.to_ascii_uppercase(),
                        'A' | 'S' | 'D' | 'F' | 'X' | 'O' | 'B'
                    ) {
                        count += 1;
                    }
                }
            }
        }
        count
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_rucll_catches_format_arity_earmuffs_eq_number_and_o_n2_append() {
        let code = r#"
            (defvar bad-global 10)
            (defun demo (xs)
              (let ((acc nil))
                (dolist (x xs acc)
                  (if (eq x 42)
                      (progn
                        (format nil "Value ~A and ~D" x)
                        (setq acc (append acc (list x))))))))
        "#;
        let diags = Rucll::check_str(code).unwrap();
        let codes: Vec<&str> = diags.iter().map(|d| d.code).collect();

        assert!(codes.contains(&"rucll::missing-earmuffs"));
        assert!(codes.contains(&"rucll::eq-on-number"));
        assert!(codes.contains(&"rucll::redundant-progn"));
        assert!(codes.contains(&"rucll::format-directive-arity"));
        assert!(codes.contains(&"rucll::o-n2-append-in-loop"));
    }

    #[test]
    fn test_rucll_deterministic_sexp_autofix() {
        let code = "(if (> x 0) (progn (print x) (eq x 42)) nil)";
        let (fixed, diags) = Rucll::fix_str(code).unwrap();
        assert_eq!(diags.len(), 2);
        assert_eq!(fixed, "(WHEN (> X 0) (PRINT X) (EQL X 42))");
    }
}
