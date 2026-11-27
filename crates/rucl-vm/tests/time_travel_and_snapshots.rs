use rucl_vm::timeline::TimelineEventKind;
use rucl_vm::Vm;

fn eval_prin1(vm: &mut Vm, code: &str) -> String {
    let val = vm.eval_str(code).unwrap();
    vm.heap.prin1(val)
}

#[test]
fn test_complete_vm_snapshot_diff_and_reusable_rollback() {
    let mut vm = Vm::new();
    vm.eval_str(
        r#"
        (defparameter *g-val* 10)
        (defclass base-box () ((x :initarg :x :accessor box-x)))
        (defun make-counter (start)
          (let ((c start))
            (lambda () (setq c (1+ c)) c)))
        (defparameter *cnt* (make-counter 5))
        "#,
    )
    .unwrap();

    // Advance counter once before snapshot -> 6
    let before = eval_prin1(&mut vm, "(funcall *cnt*)");
    assert_eq!(before, "6");

    vm.fork_world("w1");

    // Mutate everything after fork: global, new defun, new defclass, new defmacro, lexical cell, stdout
    vm.eval_str(
        r#"
        (setq *g-val* 999)
        (defun ephemeral-fn (n) (* n 2))
        (defmacro ephemeral-mac (x) `(+ ,x 1))
        (defclass ephemeral-cls () ((slot-a :initform 1)))
        (funcall *cnt*)
        (funcall *cnt*)
        (format t "speculative-output")
        "#,
    )
    .unwrap();

    let live_cnt = eval_prin1(&mut vm, "(funcall *cnt*)");
    assert_eq!(live_cnt, "9");

    let diff = vm.diff_world("w1").expect("diff_world should succeed");
    assert!(
        diff.changed_globals.iter().any(|g| g.name.contains("*G-VAL*")),
        "diff should report *G-VAL* change: {diff:?}"
    );
    assert!(
        diff.changed_functions
            .iter()
            .any(|f| f.contains("EPHEMERAL-FN")),
        "diff should report EPHEMERAL-FN: {diff:?}"
    );
    assert!(
        diff.changed_classes
            .iter()
            .any(|c| c.contains("EPHEMERAL-CLS")),
        "diff should report EPHEMERAL-CLS: {diff:?}"
    );
    assert!(
        diff.changed_macros.iter().any(|m| m.contains("EPHEMERAL-MAC")),
        "diff should report EPHEMERAL-MAC: {diff:?}"
    );
    assert!(diff.stdout_delta.contains("speculative-output"));

    // First rollback restores globals, eliminates defun/defmacro/defclass, AND restores closed-over cell!
    vm.rollback_world("w1").expect("rollback should succeed");
    assert_eq!(eval_prin1(&mut vm, "*g-val*"), "10");
    assert!(vm.eval_str("(fboundp 'ephemeral-fn)").unwrap().is_nil());
    assert!(vm.eval_str("(find-class 'ephemeral-cls nil)").unwrap().is_nil());
    assert!(vm.eval_str("(macro-function 'ephemeral-mac)").unwrap().is_nil());
    assert_eq!(eval_prin1(&mut vm, "(funcall *cnt*)"), "7");

    // Rollback a SECOND time to prove snapshots remain reusable & uncorrupted after rollback!
    vm.rollback_world("w1").expect("second rollback should succeed");
    assert_eq!(eval_prin1(&mut vm, "(funcall *cnt*)"), "7");

    // eval_sandboxed also rolls back defun/defclass cleanly
    let _ = vm.eval_sandboxed(
        "(progn (defun leaked-fn () 1) (error \"boom\"))",
        100_000,
        true,
    );
    assert!(vm.eval_str("(fboundp 'leaked-fn)").unwrap().is_nil());
}

#[test]
fn test_time_travel_record_goto_back_forward_and_over() {
    let mut vm = Vm::new();
    vm.eval_str(
        r#"
        (defparameter *balance* 100)
        (defstruct acct (amount 0))
        (defparameter *acct* (make-acct :amount 100))
        (defparameter *pair* (cons 'init 0))
        (defun apply-fee (fee)
          (setq *balance* (- *balance* fee))
          (setf (acct-amount *acct*) (- (acct-amount *acct*) fee))
          *balance*)
        (defun run-ledger ()
          (format t "start;")
          (apply-fee 15)
          (rplaca *pair* 'mid)
          (apply-fee 25)
          (format t "done;")
          *balance*)
        "#,
    )
    .unwrap();

    let run = vm.record_eval("(run-ledger)");
    assert!(run.error.is_none(), "unexpected error: {:?}", run.error);
    assert_eq!(run.result.as_deref(), Some("60"));
    assert!(run.total_steps >= 8);

    let events = &vm.timeline().expect("timeline recorded").events;
    assert!(events.iter().any(|e| e.kind == TimelineEventKind::Call));
    assert!(events.iter().any(|e| e.kind == TimelineEventKind::Return));
    assert!(events.iter().any(|e| e.kind == TimelineEventKind::VarWrite));
    assert!(events.iter().any(|e| e.kind == TimelineEventKind::HeapWrite));
    assert!(events.iter().any(|e| e.kind == TimelineEventKind::Output));

    // Find the two writes to *BALANCE* (100->85 and 85->60)
    let balance_writes: Vec<usize> = events
        .iter()
        .filter(|e| e.kind == TimelineEventKind::VarWrite && e.target.contains("*BALANCE*"))
        .map(|e| e.step)
        .collect();
    assert_eq!(balance_writes.len(), 2, "events: {events:?}");

    // Jump to first *BALANCE* write -> live VM should have 85!
    let view1 = vm
        .timeline_goto(balance_writes[0])
        .expect("goto first balance write");
    assert_eq!(view1.current_step, balance_writes[0]);
    assert_eq!(eval_prin1(&mut vm, "*balance*"), "85");

    // Step backward right before first write -> live VM should have 100!
    vm.timeline_step_back(1).expect("step back 1");
    assert_eq!(eval_prin1(&mut vm, "*balance*"), "100");

    // Jump to second write -> 60, then check (car *pair*) -> MID
    vm.timeline_goto(balance_writes[1])
        .expect("goto second balance write");
    assert_eq!(eval_prin1(&mut vm, "*balance*"), "60");
    assert_eq!(eval_prin1(&mut vm, "(car *pair*)"), "MID");

    // Jump back to step 0 -> pre-run state (*balance* = 100, (car *pair*) = INIT, (acct-amount *acct*) = 100)
    vm.timeline_goto(0).expect("goto step 0");
    assert_eq!(eval_prin1(&mut vm, "*balance*"), "100");
    assert_eq!(eval_prin1(&mut vm, "(car *pair*)"), "INIT");
    assert_eq!(eval_prin1(&mut vm, "(acct-amount *acct*)"), "100");

    // Step forward to end restores 60
    let last_step = vm.timeline().unwrap().events.last().unwrap().step;
    vm.timeline_goto(last_step).expect("goto end");
    assert_eq!(eval_prin1(&mut vm, "*balance*"), "60");
    assert_eq!(eval_prin1(&mut vm, "(acct-amount *acct*)"), "60");
}

#[test]
fn test_reverse_watchpoint_and_fork_and_replay_fix() {
    let mut vm = Vm::new();
    vm.eval_str(
        r#"
        (defparameter *total* 0)
        (defclass widget () ((count :initform 0 :accessor widget-count)))
        (defparameter *w* (make-instance 'widget))
        (defun bad-step (x)
          (setq *total* (+ *total* x))
          (setf (widget-count *w*) (- x 5))
          (/ 100 (widget-count *w*)))
        (defun pipeline ()
          (bad-step 10)
          (bad-step 5))
        "#,
    )
    .unwrap();

    // Recording captures the division-by-zero when (bad-step 5) sets count to 0!
    let run = vm.record_eval("(pipeline)");
    assert!(run.error.is_some(), "expected division-by-zero in bad run");

    let cond_events: Vec<_> = vm
        .timeline()
        .unwrap()
        .events
        .iter()
        .filter(|e| e.kind == TimelineEventKind::Condition)
        .collect();
    assert!(!cond_events.is_empty(), "Condition event should be recorded");

    // Reverse-watch finds writes to *TOTAL* and slot COUNT in reverse chronological order
    let total_hits = vm.timeline_reverse_watch("*TOTAL*", None);
    assert_eq!(total_hits.len(), 2);
    assert!(total_hits[0].step > total_hits[1].step);
    assert!(total_hits[0].fn_name.contains("BAD-STEP"));

    let slot_hits = vm.timeline_reverse_watch("COUNT", None);
    assert_eq!(slot_hits.len(), 2);
    assert_eq!(slot_hits[0].new_val, "0");
    assert_eq!(slot_hits[1].new_val, "5");

    // Speculatively fork & replay with a fix without mutating the live VM yet
    let cmp = vm
        .timeline_fork_and_replay(
            r#"(defun bad-step (x)
                 (setq *total* (+ *total* x))
                 (setf (widget-count *w*) (max 1 (- x 5)))
                 (/ 100 (widget-count *w*)))"#,
            Some("clamp-divisor".to_string()),
            None,
        )
        .expect("fork_and_replay should succeed");

    assert!(cmp.original_error.is_some());
    assert!(cmp.patched_error.is_none());
    assert_eq!(cmp.patched_result.as_deref(), Some("100"));
    assert!(cmp.first_divergence_step.is_some());

    // Live VM still has the buggy function before commit!
    assert!(vm.eval_str("(bad-step 5)").is_err());

    // Discarding an unrelated branch works cleanly
    let cmp2 = vm
        .timeline_fork_and_replay(
            "(defun bad-step (x) x)",
            Some("discard-me".to_string()),
            None,
        )
        .unwrap();
    vm.discard_branch(&cmp2.branch_id).unwrap();

    // Committing clamp-divisor updates the live VM to the winning fix!
    vm.commit_branch(&cmp.branch_id).unwrap();
    let ok_val = eval_prin1(&mut vm, "(bad-step 5)");
    assert_eq!(ok_val, "100");
}

#[test]
fn test_lisp_rucl_debug_time_travel_api() {
    let mut vm = Vm::new();
    vm.eval_str(
        r#"
        (defparameter *counter* 1)
        (defun bump () (setq *counter* (* *counter* 2)))
        "#,
    )
    .unwrap();

    let summary = vm
        .eval_str(r#"(rucl-debug:record-eval "(progn (bump) (bump) *counter*)")"#)
        .unwrap();
    assert!(!summary.is_nil());
    assert_eq!(eval_prin1(&mut vm, "*counter*"), "4");

    let watch = vm.eval_str(r#"(rucl-debug:reverse-watch "*COUNTER*")"#).unwrap();
    let len = eval_prin1(&mut vm, r#"(length (rucl-debug:reverse-watch "*COUNTER*"))"#);
    assert!(!watch.is_nil());
    assert_eq!(len, "2");

    vm.eval_str("(rucl-debug:timeline-goto 0)").unwrap();
    assert_eq!(eval_prin1(&mut vm, "*counter*"), "1");
}
