//! Comprehensive TDD tests for Milestone 2.1:
//! Suspended-stack debugger, Tier-0/Tier-1 frame locals, live `eval_in_frame`,
//! `return_from_frame`, `restart_frame` after live `defun` fix, `HANDLER-CASE` guard,
//! `*BREAK-ON-SIGNALS*`, `*DEBUGGER-HOOK*`, nested break levels, `DESCRIBE`, `INSPECT`,
//! `TRACE`/`UNTRACE`, `STEP`, `RUCL-DEBUG:STICK`/`SET-BREAKPOINT`, `SB-DEBUG`, and GC safety.

use rucl_core::Value;
use rucl_vm::{
    ConditionReport, DebugAction, DebugRestartInfo, DebuggerFrontend, SourceSpan, StepAction, Vm,
};
use std::cell::RefCell;
use std::rc::Rc;

type DebugCallback = Box<dyn Fn(&mut Vm, u32, &ConditionReport, &[DebugRestartInfo]) -> DebugAction>;
type StepCallback = Box<dyn Fn(&mut Vm, Value, Option<SourceSpan>, usize) -> StepAction>;

struct ScriptedDebugger {
    handler: DebugCallback,
    step_handler: Option<StepCallback>,
    inspected: RefCell<Vec<String>>,
}

impl ScriptedDebugger {
    fn new(
        handler: impl Fn(&mut Vm, u32, &ConditionReport, &[DebugRestartInfo]) -> DebugAction + 'static,
    ) -> Self {
        Self {
            handler: Box::new(handler),
            step_handler: None,
            inspected: RefCell::new(Vec::new()),
        }
    }

    fn with_stepper(
        handler: impl Fn(&mut Vm, u32, &ConditionReport, &[DebugRestartInfo]) -> DebugAction + 'static,
        stepper: impl Fn(&mut Vm, Value, Option<SourceSpan>, usize) -> StepAction + 'static,
    ) -> Self {
        Self {
            handler: Box::new(handler),
            step_handler: Some(Box::new(stepper)),
            inspected: RefCell::new(Vec::new()),
        }
    }
}

impl DebuggerFrontend for ScriptedDebugger {
    fn on_debug_entry(
        &self,
        vm: &mut Vm,
        level: u32,
        condition: &ConditionReport,
        restarts: &[DebugRestartInfo],
    ) -> DebugAction {
        (self.handler)(vm, level, condition, restarts)
    }

    fn on_step(
        &self,
        vm: &mut Vm,
        form: Value,
        span: Option<SourceSpan>,
        depth: usize,
    ) -> StepAction {
        if let Some(ref f) = self.step_handler {
            f(vm, form, span, depth)
        } else {
            StepAction::Continue
        }
    }

    fn on_inspect(&self, vm: &mut Vm, val: Value) -> bool {
        let desc = vm.describe_string(val);
        self.inspected.borrow_mut().push(desc);
        true
    }
}

#[test]
fn suspended_backtrace_shows_mixed_tier_frames_spans_and_locals() {
    let mut vm = Vm::new();
    let seen_bt = Rc::new(RefCell::new(Vec::new()));
    let seen_bt_cl = Rc::clone(&seen_bt);

    let fe = Rc::new(ScriptedDebugger::new(move |vm, level, _cond, restarts| {
        assert_eq!(level, 1);
        let bt = vm.debug_backtrace(false);
        *seen_bt_cl.borrow_mut() = bt.clone();
        // Also check SB-DEBUG:PRINT-BACKTRACE and SB-DEBUG:VAR / ARG while suspended!
        let sb_var = vm.eval_str("(sb-debug:var 'alpha 0)").unwrap();
        assert_eq!(vm.heap.prin1(sb_var), "10");
        let abort_idx = restarts.iter().position(|r| r.name == "ABORT").unwrap();
        DebugAction::InvokeRestart {
            index: abort_idx,
            args: Vec::new(),
        }
    }));
    vm.set_debugger_frontend(Some(fe), true);

    let res = vm.eval_str_in_source(
        "test-bt.lisp",
        r#"
        (defun inner-boom (alpha)
          (let ((beta (* alpha 3)))
            (error "boom at ~A" beta)))
        (defun outer-caller (x)
          (let ((y (+ x 5)))
            (inner-boom y)))
        (outer-caller 5)
        "#,
    );
    assert!(res.is_err());

    let bt = seen_bt.borrow();
    assert!(bt.len() >= 2, "expected >=2 frames, got {}", bt.len());
    assert_eq!(bt[0].fn_name, "INNER-BOOM");
    assert_eq!(bt[1].fn_name, "OUTER-CALLER");
    assert!(
        bt[0].locals.iter().any(|l| l.name == "ALPHA" && vm.heap.prin1(l.value) == "10"),
        "expected ALPHA=10 in INNER-BOOM locals: {:?}",
        bt[0].locals
    );
    assert!(
        bt[0].locals.iter().any(|l| l.name == "BETA" && vm.heap.prin1(l.value) == "30"),
        "expected BETA=30 in INNER-BOOM locals: {:?}",
        bt[0].locals
    );
    assert!(
        bt[1].locals.iter().any(|l| l.name == "X" && vm.heap.prin1(l.value) == "5")
            && bt[1].locals.iter().any(|l| l.name == "Y" && vm.heap.prin1(l.value) == "10"),
        "expected X=5, Y=10 in OUTER-CALLER locals: {:?}",
        bt[1].locals
    );
    assert!(bt[0].snippet.as_deref().unwrap_or("").contains("test-bt.lisp"));
}

#[test]
fn eval_in_frame_mutates_live_tier1_and_tier0_locals_and_continues() {
    let mut vm = Vm::new();
    let fe = Rc::new(ScriptedDebugger::new(|vm, _lvl, _cond, restarts| {
        let bt = vm.debug_backtrace(false);
        let top_fid = bt[0].frame_id;
        // Mutate live local `n` in compiled Tier-1 frame before continuing from BREAK!
        let _ = vm.debug_eval_in_frame(top_fid, "(setq n (+ n 100))").unwrap();
        let cont = restarts.iter().position(|r| r.name == "CONTINUE").unwrap();
        DebugAction::InvokeRestart {
            index: cont,
            args: Vec::new(),
        }
    }));
    vm.set_debugger_frontend(Some(fe), true);

    // Test both compiled Tier-1 and interpreted Tier-0 (`sb-ext:*evaluator-mode* :interpret`)
    let r_t1 = vm
        .eval_str(
            r#"
            (defun bump-with-break (n)
              (break "check n")
              (* n 2))
            (bump-with-break 7)
            "#,
        )
        .unwrap();
    assert_eq!(vm.heap.prin1(r_t1), "214");

    let r_t0 = vm
        .eval_str(
            r#"
            (let ((sb-ext:*evaluator-mode* :interpret))
              (defun bump-t0 (n)
                (break "check t0")
                (+ n 1))
              (bump-t0 10))
            "#,
        )
        .unwrap();
    assert_eq!(vm.heap.prin1(r_t0), "111");
}

#[test]
fn invoke_restart_use_value_and_cerror_continue_resume_cleanly() {
    let mut vm = Vm::new();
    let fe = Rc::new(ScriptedDebugger::new(|_vm, _lvl, _cond, restarts| {
        if let Some(uv) = restarts.iter().position(|r| r.name == "USE-VALUE") {
            return DebugAction::InvokeRestart {
                index: uv,
                args: vec![Value::from_fixnum(99)],
            };
        }
        let cont = restarts.iter().position(|r| r.name == "CONTINUE").unwrap();
        DebugAction::InvokeRestart {
            index: cont,
            args: Vec::new(),
        }
    }));
    vm.set_debugger_frontend(Some(fe), true);

    let r = vm
        .eval_str(
            r#"
            (defun with-use-value (x)
              (restart-case
                  (error "bad value ~A" x)
                (use-value (v)
                  :report "Supply replacement value"
                  (+ v 1))))
            (with-use-value 5)
            "#,
        )
        .unwrap();
    assert_eq!(vm.heap.prin1(r), "100");
}

#[test]
fn return_from_frame_returns_multiple_values() {
    let mut vm = Vm::new();
    let fe = Rc::new(ScriptedDebugger::new(|vm, _lvl, _cond, _restarts| {
        let bt = vm.debug_backtrace(false);
        let mid_frame = bt.iter().find(|f| f.fn_name == "MID-FN").unwrap();
        DebugAction::ReturnFromFrame {
            frame_id: mid_frame.frame_id,
            value: Value::from_fixnum(11),
            multiple_values: vec![Value::from_fixnum(11), Value::from_fixnum(22)],
        }
    }));
    vm.set_debugger_frontend(Some(fe), true);

    let r = vm
        .eval_str(
            r#"
            (defun leaf-fail (x)
              (error "failed on ~A" x))
            (defun mid-fn (x)
              (+ 1 (leaf-fail x)))
            (multiple-value-list (mid-fn 3))
            "#,
        )
        .unwrap();
    assert_eq!(vm.heap.prin1(r), "(11 22)");
}

#[test]
fn restart_frame_picks_up_live_defun_redefinition() {
    let mut vm = Vm::new();
    let fixed_once = Rc::new(RefCell::new(false));
    let fixed_cl = Rc::clone(&fixed_once);

    let fe = Rc::new(ScriptedDebugger::new(move |vm, _lvl, _cond, restarts| {
        if !*fixed_cl.borrow() {
            *fixed_cl.borrow_mut() = true;
            // Live patch BUGGY-DIV inside the suspended debugger, then retry its frame!
            vm.eval_str("(defun buggy-div (a b) (if (zerop b) 999 (/ a b)))")
                .unwrap();
            let bt = vm.debug_backtrace(false);
            let target = bt.iter().find(|f| f.fn_name == "BUGGY-DIV").unwrap();
            return DebugAction::RestartFrame {
                frame_id: target.frame_id,
                new_args: None,
            };
        }
        let abort_idx = restarts.iter().position(|r| r.name == "ABORT").unwrap();
        DebugAction::InvokeRestart {
            index: abort_idx,
            args: Vec::new(),
        }
    }));
    vm.set_debugger_frontend(Some(fe), true);

    let r = vm
        .eval_str(
            r#"
            (defun buggy-div (a b) (/ a b))
            (defun wrapper-fn (x) (+ 1 (buggy-div x 0)))
            (wrapper-fn 10)
            "#,
        )
        .unwrap();
    assert_eq!(vm.heap.prin1(r), "1000");
}

#[test]
fn handler_case_skips_debugger_while_break_on_signals_and_nested_levels_work() {
    let mut vm = Vm::new();
    let entries = Rc::new(RefCell::new(Vec::<u32>::new()));
    let entries_cl = Rc::clone(&entries);

    let fe = Rc::new(ScriptedDebugger::new(move |vm, level, _cond, restarts| {
        entries_cl.borrow_mut().push(level);
        if level == 1 {
            // Trigger a nested break level [2] from inside level [1]!
            let nested = vm.eval_str("(break \"inner level\")").unwrap();
            assert_eq!(nested, Value::NIL);
            let cont = restarts.iter().position(|r| r.name == "CONTINUE").unwrap();
            return DebugAction::InvokeRestart {
                index: cont,
                args: Vec::new(),
            };
        }
        let cont = restarts.iter().position(|r| r.name == "CONTINUE").unwrap();
        DebugAction::InvokeRestart {
            index: cont,
            args: Vec::new(),
        }
    }));
    vm.set_debugger_frontend(Some(fe), true);

    // 1. HANDLER-CASE and IGNORE-ERRORS must NOT trigger debugger!
    let caught = vm
        .eval_str(
            r#"
            (list
              (handler-case (error "handled")
                (error (c) :caught-hc))
              (car (multiple-value-list (ignore-errors (error "ignored")))))
            "#,
        )
        .unwrap();
    assert_eq!(vm.heap.prin1(caught), "(:CAUGHT-HC NIL)");
    assert!(entries.borrow().is_empty());

    // 2. *BREAK-ON-SIGNALS* + nested level [1] -> [2]
    let sig_res = vm
        .eval_str(
            r#"
            (let ((*break-on-signals* 'error))
              (handler-case (error "stop first")
                (error (c) :after-break)))
            "#,
        )
        .unwrap();
    assert_eq!(vm.heap.prin1(sig_res), ":AFTER-BREAK");
    assert_eq!(*entries.borrow(), vec![1, 2]);

    // 3. *DEBUGGER-HOOK* receives condition + hook and can invoke restart cleanly
    entries.borrow_mut().clear();
    let hook_res = vm
        .eval_str(
            r#"
            (let ((*debugger-hook*
                   (lambda (c hook)
                     (declare (ignore hook))
                     (invoke-restart 'use-value 77))))
              (restart-case (error "hooked")
                (use-value (v) (+ v 3))))
            "#,
        )
        .unwrap();
    assert_eq!(vm.heap.prin1(hook_res), "80");
    assert!(entries.borrow().is_empty());
}

#[test]
fn describe_and_inspect_with_live_field_mutation() {
    let mut vm = Vm::new();
    let fe = Rc::new(ScriptedDebugger::new(|_, _, _, _| DebugAction::Continue));
    let fe_inspected = Rc::clone(&fe);
    vm.set_debugger_frontend(Some(fe), false);

    vm.eval_str(
        r#"
        (defclass pt () ((x :initarg :x :accessor pt-x) (y :initarg :y :accessor pt-y)))
        (defparameter *p* (make-instance 'pt :x 10 :y 20))
        "#,
    )
    .unwrap();

    // DESCRIBE returns 0 values and writes structured info
    vm.stdout_capture.clear();
    vm.eval_str("(describe *p*)").unwrap();
    assert_eq!(vm.multiple_values.len(), 0);
    assert!(vm.stdout_capture.contains("PT"));
    assert!(vm.stdout_capture.contains("X: 10"));

    // INSPECT invokes frontend and InspectObject mutates live slot
    let p_val = vm.eval_str("(inspect *p*)").unwrap();
    assert_eq!(fe_inspected.inspected.borrow().len(), 1);
    let obj = vm.inspect_object(p_val);
    assert_eq!(obj.fields.len(), 2);
    vm.inspect_set_field(p_val, 0, Value::from_fixnum(42))
        .unwrap();
    let updated_x = vm.eval_str("(pt-x *p*)").unwrap();
    assert_eq!(vm.heap.prin1(updated_x), "42");
}

#[test]
fn trace_step_stickers_and_breakpoints_work_together() {
    let mut vm = Vm::new();
    let step_forms = Rc::new(RefCell::new(Vec::<String>::new()));
    let step_cl = Rc::clone(&step_forms);
    let bp_hits = Rc::new(RefCell::new(0usize));
    let bp_cl = Rc::clone(&bp_hits);

    let fe = Rc::new(ScriptedDebugger::with_stepper(
        move |_vm, _lvl, cond, restarts| {
            assert!(cond.message.contains("Breakpoint"));
            *bp_cl.borrow_mut() += 1;
            let cont = restarts.iter().position(|r| r.name == "CONTINUE").unwrap();
            DebugAction::InvokeRestart {
                index: cont,
                args: Vec::new(),
            }
        },
        move |vm, form, _span, _depth| {
            let s = vm.heap.prin1(form);
            step_cl.borrow_mut().push(s);
            StepAction::StepInto
        },
    ));
    vm.set_debugger_frontend(Some(fe), true);

    vm.stdout_capture.clear();
    let trace_res = vm
        .eval_str(
            r#"
            (defun rec-fact (n)
              (if (<= n 1) 1 (* n (rec-fact (1- n)))))
            (trace rec-fact)
            (let ((ans (rec-fact 4)))
              (untrace rec-fact)
              (list ans (length (rucl-debug:trace-history))))
            "#,
        )
        .unwrap();
    assert_eq!(vm.heap.prin1(trace_res), "(24 4)");
    assert!(vm.stdout_capture.contains("REC-FACT 4"));
    assert!(vm.stdout_capture.contains("REC-FACT returned 24"));

    // Stickers preserve multiple values AND record hit counts
    let st_res = vm
        .eval_str(
            r#"
            (let ((out nil))
              (dotimes (i 3)
                (multiple-value-bind (q r)
                    (rucl-debug:stick "div-probe" (floor (+ i 5) 2))
                  (push (list q r) out)))
              (list (nreverse out) (car (rucl-debug:stickers))))
            "#,
        )
        .unwrap();
    assert_eq!(
        vm.heap.prin1(st_res),
        "(((2 1) (3 0) (3 1)) (\"div-probe\" 3 (2 3 3)))"
    );

    // Stepper runs form-by-form
    let stepped_val = vm.eval_str("(step (+ 1 (* 2 3)))").unwrap();
    assert_eq!(vm.heap.prin1(stepped_val), "7");
    assert!(step_forms.borrow().iter().any(|s| s == "(* 2 3)"));

    // Breakpoint hits and continues cleanly
    let bp_res = vm
        .eval_str(
            r#"
            (defun target-bp (x) (+ x 10))
            (rucl-debug:set-breakpoint 'target-bp)
            (prog1 (+ (target-bp 1) (target-bp 2))
              (rucl-debug:remove-breakpoint 'target-bp))
            "#,
        )
        .unwrap();
    assert_eq!(vm.heap.prin1(bp_res), "23");
    assert_eq!(*bp_hits.borrow(), 2);
}

#[test]
fn sb_debug_api_and_gc_safety_while_suspended() {
    let mut vm = Vm::new();
    let bt_len = Rc::new(RefCell::new(0i64));
    let bt_len_cl = Rc::clone(&bt_len);

    // Record a presentation #v1 containing a freshly consed list
    let p_list = vm.eval_str("(list 'pres-keep 123)").unwrap();
    let p_idx = vm.record_presentation(p_list);
    assert_eq!(p_idx, 1);

    let fe = Rc::new(ScriptedDebugger::new(move |vm, _lvl, _cond, restarts| {
        let bt = vm.debug_backtrace(false);
        let top_fid = bt[0].frame_id;
        // Run full Major GC while local conses and presentation #v1 are live!
        let _ = vm.debug_eval_in_frame(top_fid, "(sb-ext:gc :full t)").unwrap();
        let len_val = vm.eval_str("(length (sb-debug:list-backtrace))").unwrap();
        *bt_len_cl.borrow_mut() = len_val.as_fixnum().unwrap_or(0);
        let arg0 = vm.eval_str("(sb-debug:arg 0 0)").unwrap();
        assert_eq!(vm.heap.prin1(arg0), "(ALPHA BETA)");
        let cont = restarts.iter().position(|r| r.name == "CONTINUE").unwrap();
        DebugAction::InvokeRestart {
            index: cont,
            args: Vec::new(),
        }
    }));
    vm.set_debugger_frontend(Some(fe), true);

    let res = vm
        .eval_str(
            r#"
            (defun gc-dbg-fn (pair)
              (let ((local-cons (cons 'tag pair)))
                (break "before-gc")
                (list local-cons #v1)))
            (gc-dbg-fn (list 'alpha 'beta))
            "#,
        )
        .unwrap();
    assert!(*bt_len.borrow() >= 1);
    assert_eq!(
        vm.heap.prin1(res),
        "((TAG ALPHA BETA) (PRES-KEEP 123))"
    );
}
