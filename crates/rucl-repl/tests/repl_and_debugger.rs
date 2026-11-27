//! TDD Integration Tests for Milestone 2.2:
//! Modern terminal REPL, multi-line balanced S-expr validator, completion & autodoc,
//! ANSI history variables (`*`, `**`, `***`, `+`, `++`, `+++`, `/`, `//`, `///`),
//! SLY object presentations (`#vN`), scripted CLISP+SLY debugger loop,
//! live inspector drill-down & slot mutation, and nested break levels.

use rucl_repl::editor::{BalanceStatus, CompletionSnapshot, autodoc_hint, complete_token, is_balanced_sexp};
use rucl_repl::{ReplIo, ReplSession};
use rucl_vm::Vm;
use std::rc::Rc;

#[test]
fn balanced_sexp_validator_handles_parens_strings_chars_and_comments() {
    assert_eq!(is_balanced_sexp("(+ 1 2)"), BalanceStatus::Complete);
    assert_eq!(is_balanced_sexp("(defun foo (x)\n  (+ x 1))"), BalanceStatus::Complete);
    assert_eq!(is_balanced_sexp("(defun foo (x)\n  (+ x 1)"), BalanceStatus::Incomplete);
    assert_eq!(is_balanced_sexp("(format nil \"hello (unmatched\""), BalanceStatus::Incomplete);
    assert_eq!(is_balanced_sexp("(format nil \"escaped \\\" paren (\")"), BalanceStatus::Complete);
    assert_eq!(is_balanced_sexp("(char= ch #\\()"), BalanceStatus::Complete);
    assert_eq!(is_balanced_sexp("; comment with (\n(+ 1 2)"), BalanceStatus::Complete);
    assert_eq!(is_balanced_sexp("#| outer #| inner ( |# still |# 42"), BalanceStatus::Complete);
    assert_eq!(is_balanced_sexp("#| unclosed comment"), BalanceStatus::Incomplete);
    assert_eq!(is_balanced_sexp("(+ 1 2))"), BalanceStatus::ExtraClose);
}

#[test]
fn completer_and_autodoc_work_across_packages_and_commands() {
    let mut vm = Vm::new();
    vm.eval_str("(defun my-special-adder (alpha &optional (beta 10)) (+ alpha beta))")
        .unwrap();
    let snap = CompletionSnapshot::from_vm(&vm);

    let (start_fn, cands) = complete_token(&snap, "(my-spec", 8);
    assert_eq!(start_fn, 1);
    assert!(cands.iter().any(|c| c == "my-special-adder"));

    let (start_cmd, cmds) = complete_token(&snap, ":tra", 4);
    assert_eq!(start_cmd, 0);
    assert!(cmds.iter().any(|c| c == ":trace-history"));

    let hint = autodoc_hint(&snap, "(my-special-adder 5 ");
    assert!(
        hint.as_deref().unwrap_or("").contains("alpha &optional beta"),
        "unexpected autodoc hint: {hint:?}"
    );
}

#[test]
fn repl_tracks_ansi_history_variables_packages_and_presentations() {
    let io = ReplIo::new_scripted([
        "10",
        "(+ * 5)",
        "(values 'a 'b)",
        "(list * ** ***)",
        "(car /)",
        ":p cl",
        ":p cl-user",
        "(make-package :demo-pkg :use '(:cl))",
        "(in-package :demo-pkg)",
        "(list #v1 #v2)",
        ":q",
    ]);
    let vm = Vm::new();
    let mut sess = ReplSession::new(vm, Rc::clone(&io));
    sess.run();

    let out = io.scripted_output();
    assert!(out.contains("10  ; #v1"), "missing #v1 in output:\n{out}");
    assert!(out.contains("15  ; #v2"), "missing #v2 in output:\n{out}");
    assert!(out.contains("(A 15 10)"), "expected (* ** ***) = (A 15 10):\n{out}");
    assert!(out.contains("DEMO-PKG> "), "expected dynamic DEMO-PKG> prompt:\n{out}");
    assert!(out.contains("(10 15)"), "expected (#v1 #v2) = (10 15):\n{out}");
}

#[test]
fn scripted_debugger_session_eval_in_frame_and_retry_after_live_fix() {
    let io = ReplIo::new_scripted([
        "(defun buggy-step (x) (declare (optimize (speed 0))) (let ((scaled (* x 2))) (/ 100 (- scaled 10))))",
        "(defun driver-fn (n) (+ 1 (buggy-step n)))",
        "(driver-fn 5)",
        // Inside debugger [Level 1]:
        ":bt",
        ":l",
        ":e scaled",
        ":u",
        ":e n",
        ":d",
        "(defun buggy-step (x) (if (= x 5) 42 (/ 100 (- (* x 2) 10))))",
        ":retry",
        // After retry resumes driver-fn, result should be (+ 1 42) = 43!
        ":q",
    ]);
    let vm = Vm::new();
    let mut sess = ReplSession::new(vm, Rc::clone(&io));
    sess.run();

    let out = io.scripted_output();
    assert!(out.contains("Debugger [Level 1]"), "expected debugger entry:\n{out}");
    assert!(out.contains("CL-USER[1]> "), "expected break prompt:\n{out}");
    assert!(out.contains("SCALED = 10"), "expected SCALED local:\n{out}");
    assert!(out.contains("Selected frame [1]: DRIVER-FN"), "expected :u frame switch:\n{out}");
    assert!(out.contains("43  ; #v"), "expected recovered value 43 after :retry:\n{out}");
}

#[test]
fn scripted_debugger_bare_restart_ret_inspector_and_nested_break() {
    let io = ReplIo::new_scripted([
        "(defclass item () ((val :initarg :val :accessor item-val)))",
        "(defparameter *it* (make-instance 'item :val 10))",
        // Test :i interactive inspector mutation
        ":i *it*",
        "d",
        "set 0 77",
        "q",
        "(item-val *it*)",
        // Test USE-VALUE bare restart `0`
        "(restart-case (error \"need number\") (use-value (v) :report \"Give value\" (+ v 3)))",
        "0",
        "50",
        // Test nested break levels [1] -> [2] -> :q -> :ret
        "(defun boom () (error \"lvl1\"))",
        "(defun catch-me () (+ 10 (boom)))",
        "(catch-me)",
        "(break \"lvl2\")",
        "0",   // continue lvl2 break
        ":u",  // select CATCH-ME
        ":ret 123",
        ":q",
    ]);
    let vm = Vm::new();
    let mut sess = ReplSession::new(vm, Rc::clone(&io));
    sess.run();

    let out = io.scripted_output();
    assert!(out.contains("Updated field [0] => 77"), "expected inspector mutation:\n{out}");
    assert!(out.contains("77  ; #v"), "expected updated item-val 77:\n{out}");
    assert!(out.contains("53  ; #v"), "expected USE-VALUE restart result 53:\n{out}");
    assert!(out.contains("CL-USER[2]> "), "expected nested level 2 prompt:\n{out}");
    assert!(out.contains("123  ; #v"), "expected :ret 123:\n{out}");
}

#[test]
fn scripted_repl_time_travel_commands_work_end_to_end() {
    let io = ReplIo::new_scripted([
        "(defparameter *x* 10)",
        "(defun calc (d) (setq *x* 99) (/ 10 d))",
        ":record (calc 0)",
        ":timeline 10",
        ":why *x*",
        ":goto 0",
        "*x*",
        ":fwd 2",
        ":back 2",
        ":fork-patch (defun calc (d) (setq *x* 42) (/ 10 (max 1 d)))",
        ":commit-patch",
        "(calc 0)",
        "*x*",
        ":q",
    ]);
    let vm = Vm::new();
    let mut sess = ReplSession::new(vm, Rc::clone(&io));
    sess.run();

    let out = io.scripted_output();
    assert!(out.contains("Recorded "), "expected :record summary:\n{out}");
    assert!(out.contains("Timeline ("), "expected :timeline header:\n{out}");
    assert!(out.contains("step #"), "expected :why reverse watch hits:\n{out}");
    assert!(out.contains("10  ; #v"), "expected *x* = 10 at step 0:\n{out}");
    assert!(out.contains("Speculative branch 'branch-1'"), "expected :fork-patch:\n{out}");
    assert!(out.contains("Committed branch 'branch-1'"), "expected :commit-patch:\n{out}");
    assert!(out.contains("42  ; #v"), "expected *x* = 42 after committed fix:\n{out}");
}
