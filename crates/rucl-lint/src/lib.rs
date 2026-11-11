//! `rucl-lint` (**Scout**): Clippy-Grade Static Linter, `FORMAT` Arity Checker,
//! Performance Analyzer, and Deterministic S-Expression Auto-Fixer (`--fix`) for Common Lisp.

use rucl_core::{Heap, SymbolId, Tag, Value};
use rucl_reader::Reader;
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

/// A Clippy-style diagnostic with an optional S-expression auto-fix (`replacement_sexp`)!
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScoutDiagnostic {
    pub code: &'static str,
    pub severity: Severity,
    pub message: String,
    pub offending_form: String,
    pub suggested_fix: Option<String>,
}

impl fmt::Display for ScoutDiagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "{}[{}]: {}", self.severity, self.code, self.message)?;
        writeln!(f, "  | {}", self.offending_form)?;
        if let Some(fix) = &self.suggested_fix {
            writeln!(f, "  = help: replace with: `{fix}`")?;
        }
        Ok(())
    }
}

impl ScoutDiagnostic {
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

pub struct Scout;

impl Scout {
    /// Run all Scout static lints on a Common Lisp source string.
    pub fn check_str(src: &str) -> Result<Vec<ScoutDiagnostic>, String> {
        let mut heap = Heap::new();
        let forms = Reader::read_all(src, &mut heap).map_err(|e| e.to_string())?;
        let mut diags = Vec::new();
        for form in forms {
            Self::lint_form(form, &heap, false, &mut diags);
        }
        Ok(diags)
    }

    /// Recursively inspect S-expressions and return an auto-fixed S-expression string (`--fix`)!
    pub fn fix_str(src: &str) -> Result<(String, Vec<ScoutDiagnostic>), String> {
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

    fn lint_form(form: Value, heap: &Heap, inside_loop: bool, diags: &mut Vec<ScoutDiagnostic>) {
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

        // 1. `scout::redundant-progn`: `(if test (progn a b) nil)` -> `(when test a b)`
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
                    diags.push(ScoutDiagnostic {
                        code: "scout::redundant-progn",
                        severity: Severity::Warn,
                        message: "single-branch `IF` wrapping `PROGN` can be simplified to `WHEN`"
                            .to_string(),
                        offending_form: heap.prin1(form),
                        suggested_fix: Some(fix),
                    });
                }
            }
        }

        // 2. `scout::eq-on-number`: `(eq x 42)` or `(eq 42 x)`
        if op == "EQ" && items.len() == 3 {
            let is_num =
                |v: Value| matches!(v.tag(), Tag::Fixnum | Tag::SingleFloat | Tag::HeapNumber);
            if is_num(items[1]) || is_num(items[2]) {
                let fix = format!("(EQL {} {})", heap.prin1(items[1]), heap.prin1(items[2]));
                diags.push(ScoutDiagnostic {
                    code: "scout::eq-on-number",
                    severity: Severity::Warn,
                    message: "`EQ` on numbers has undefined behavior in portable ANSI Common Lisp; use `EQL` or `=`"
                        .to_string(),
                    offending_form: heap.prin1(form),
                    suggested_fix: Some(fix),
                });
            }
        }

        // 3. `scout::missing-earmuffs`: `(defvar foo 1)` without `*foo*`
        if (op == "DEFVAR" || op == "DEFPARAMETER") && items.len() >= 2 {
            if let Some(var_raw) = items[1].as_symbol_raw() {
                let vname = heap.symbols.name(SymbolId(var_raw));
                if !(vname.starts_with('*') && vname.ends_with('*') && vname.len() >= 3) {
                    let fix_name = format!("*{vname}*");
                    diags.push(ScoutDiagnostic {
                        code: "scout::missing-earmuffs",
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

        // 4. `scout::format-directive-arity`: Check `(format dest "control" args...)`
        if op == "FORMAT" && items.len() >= 3 {
            if let Some(ctrl) = heap.get_str(items[2]) {
                let expected = Self::count_format_directives(&ctrl);
                let provided = items.len() - 3;
                if expected != provided {
                    diags.push(ScoutDiagnostic {
                        code: "scout::format-directive-arity",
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

        // 5. `scout::o-n2-append-in-loop`: `(setq acc (append acc (list x)))` inside a loop!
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
                        diags.push(ScoutDiagnostic {
                            code: "scout::o-n2-append-in-loop",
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
    fn test_scout_catches_format_arity_earmuffs_eq_number_and_o_n2_append() {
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
        let diags = Scout::check_str(code).unwrap();
        let codes: Vec<&str> = diags.iter().map(|d| d.code).collect();

        assert!(codes.contains(&"scout::missing-earmuffs"));
        assert!(codes.contains(&"scout::eq-on-number"));
        assert!(codes.contains(&"scout::redundant-progn"));
        assert!(codes.contains(&"scout::format-directive-arity"));
        assert!(codes.contains(&"scout::o-n2-append-in-loop"));
    }

    #[test]
    fn test_scout_deterministic_sexp_autofix() {
        let code = "(if (> x 0) (progn (print x) (eq x 42)) nil)";
        let (fixed, diags) = Scout::fix_str(code).unwrap();
        assert_eq!(diags.len(), 2);
        assert_eq!(fixed, "(WHEN (> X 0) (PRINT X) (EQL X 42))");
    }
}
