use rucl_vm::Vm;

#[test]
fn phase1_tail_recursion_emits_tail_call_self_and_runs_deep() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            "(progn
               (setf sb-ext:*evaluator-mode* :compile)
               (defun sum-tail (n acc)
                 (if (<= n 0)
                     acc
                     (sum-tail (- n 1) (+ acc n))))
               (defun sum-tail-let (n acc)
                 (let ((step 1))
                   (if (<= n 0)
                       acc
                       (sum-tail-let (- n step) (+ acc n)))))
               (list (disassemble #'sum-tail)
                     (disassemble #'sum-tail-let)
                     (sum-tail 200000 0)
                     (sum-tail-let 50000 0)))",
        )
        .expect("tail recursion test failed to evaluate");

    let items = vm.heap.list_to_vec(res).expect("expected list result");
    let dis_plain = vm.heap.get_str(items[0]).expect("expected disasm string 0");
    let dis_let = vm.heap.get_str(items[1]).expect("expected disasm string 1");
    assert!(
        dis_plain.contains("TailCallSelf"),
        "expected TailCallSelf in sum-tail disassembly:\n{dis_plain}"
    );
    assert!(
        dis_let.contains("TailCallSelf"),
        "expected TailCallSelf in sum-tail-let disassembly:\n{dis_let}"
    );
    assert_eq!(vm.heap.prin1(items[2]), "20000100000");
    assert_eq!(vm.heap.prin1(items[3]), "1250025000");
}

#[test]
fn phase1_loop_superinstructions_and_semantic_edge_cases() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            "(progn
               (setf sb-ext:*evaluator-mode* :compile)
               (defun sum-loop (n)
                 (let ((s 0))
                   (dotimes (i n s)
                     (setq s (+ s i)))))
               (defun tak-ops (x y z)
                 (if (<= x y)
                     z
                     (tak-ops (tak-ops (- x 1) y z)
                              (tak-ops (- y 1) z x)
                              (tak-ops (- z 1) x y))))
               (defun mixed-arith (x y)
                 (let ((s x))
                   (setq s (+ s y))
                   (setq s (+ s 1))
                   (setq s (- s 2))
                   s))
               (defun tricky-jumps (flag n)
                 (let ((s 0))
                   (dotimes (i n s)
                     (if flag
                         (cond ((< i 2) (setq s (+ s 10)))
                               (t (setq s (+ s i))))
                         (setq s (+ s (- i 1)))))))
               (list (disassemble #'sum-loop)
                     (sum-loop 200000)
                     (sum-loop 0)
                     (sum-loop -5)
                     (tak-ops 18 12 6)
                     (mixed-arith most-positive-fixnum 10)
                     (mixed-arith 1.5 2.0)
                     (mixed-arith 1/2 1/3)
                     (tricky-jumps t 5)
                     (tricky-jumps nil 4)))",
        )
        .expect("superinstruction edge-case test failed");

    let items = vm.heap.list_to_vec(res).expect("expected list result");
    let dis_loop = vm.heap.get_str(items[0]).expect("expected disasm string");
    assert!(
        dis_loop.contains("AddAssignLocal") && dis_loop.contains("AddConstAssignLocal"),
        "expected fused loop superinstructions in sum-loop disassembly:\n{dis_loop}"
    );
    assert_eq!(vm.heap.prin1(items[1]), "19999900000");
    assert_eq!(vm.heap.prin1(items[2]), "0");
    assert_eq!(vm.heap.prin1(items[3]), "0");
    assert_eq!(vm.heap.prin1(items[4]), "7");
    let expected_bignum = (rucl_core::Value::MOST_POSITIVE_FIXNUM as i128 + 9).to_string();
    assert_eq!(vm.heap.prin1(items[5]), expected_bignum);
    assert_eq!(vm.heap.prin1(items[6]), "2.5");
    assert_eq!(vm.heap.prin1(items[7]), "-1/6");
    // i=0 (+10), 1 (+10), 2 (+2), 3 (+3), 4 (+4) => 29
    assert_eq!(vm.heap.prin1(items[8]), "29");
    // i=0 (-1), 1 (0), 2 (+1), 3 (+2) => 2
    assert_eq!(vm.heap.prin1(items[9]), "2");
}

#[test]
fn phase1_sandboxed_fuel_still_halts_compiled_loops_and_tail_calls() {
    let mut vm = Vm::new();
    let loop_err = vm
        .eval_sandboxed(
            "(progn
               (setf sb-ext:*evaluator-mode* :compile)
               (defun spin-loop ()
                 (let ((i 0))
                   (tagbody again (setq i (+ i 1)) (go again))))
               (spin-loop))",
            500,
            false,
        )
        .expect_err("compiled infinite loop should exhaust fuel");
    assert_eq!(loop_err.condition_type, "RESOURCE-LIMIT-EXCEEDED");

    let tail_err = vm
        .eval_sandboxed(
            "(progn
               (setf sb-ext:*evaluator-mode* :compile)
               (defun spin-tail (n) (spin-tail (+ n 1)))
               (spin-tail 0))",
            500,
            false,
        )
        .expect_err("compiled infinite tail call should exhaust fuel");
    assert_eq!(tail_err.condition_type, "RESOURCE-LIMIT-EXCEEDED");
}

#[test]
fn phase2_tier2_jit_promotion_execution_and_deopt_soundness() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            "(progn
               (setf sb-ext:*evaluator-mode* :auto)
               (defun jit-loop (n)
                 (let ((s 0))
                   (dotimes (i n s)
                     (setq s (+ s i)))))
               (defun jit-tak (x y z)
                 (if (<= x y)
                     z
                     (jit-tak (jit-tak (- x 1) y z)
                              (jit-tak (- y 1) z x)
                              (jit-tak (- z 1) x y))))
               (defun jit-tail (n acc)
                 (if (<= n 0)
                     acc
                     (jit-tail (- n 1) (+ acc n))))
               (defun jit-add (x y) (+ x y))
               (dotimes (i 200) (jit-add i 1))
               (let ((loop-res (jit-loop 200000))
                     (loop-tier (sb-ext:function-tier #'jit-loop))
                     (tak-res (jit-tak 18 12 6))
                     (tak-tier (sb-ext:function-tier #'jit-tak))
                     (tak-float (jit-tak 18.0 12.0 6.0))
                     (tail-small (jit-tail 200 0))
                     (tail-big (jit-tail 200000 0))
                     (tail-tier (sb-ext:function-tier #'jit-tail))
                     (add-bignum (jit-add most-positive-fixnum 10)))
                 (list loop-res loop-tier tak-res tak-tier tak-float
                       tail-small tail-big tail-tier add-bignum)))",
        )
        .expect("Tier-2 JIT integration test failed");

    let items = vm.heap.list_to_vec(res).expect("expected list result");
    let expected_tier = if cfg!(target_arch = "aarch64") {
        "2"
    } else {
        "1"
    };

    assert_eq!(vm.heap.prin1(items[0]), "19999900000");
    assert_eq!(vm.heap.prin1(items[1]), expected_tier, "jit-loop tier");
    assert_eq!(vm.heap.prin1(items[2]), "7");
    assert_eq!(vm.heap.prin1(items[3]), expected_tier, "jit-tak tier");
    assert_eq!(vm.heap.prin1(items[4]), "7.0");
    assert_eq!(vm.heap.prin1(items[5]), "20100");
    assert_eq!(vm.heap.prin1(items[6]), "20000100000");
    assert_eq!(vm.heap.prin1(items[7]), expected_tier, "jit-tail tier");
    let expected_bignum = (rucl_core::Value::MOST_POSITIVE_FIXNUM as i128 + 10).to_string();
    assert_eq!(vm.heap.prin1(items[8]), expected_bignum);
}

#[test]
fn phase2_sandboxed_fuel_bypasses_jit_cleanly() {
    let mut vm = Vm::new();
    // Promote function outside sandbox first so jit_code is already attached
    vm.eval_str(
        "(progn
           (setf sb-ext:*evaluator-mode* :compile)
           (defun jit-spin-or-sum (n)
             (let ((s 0))
               (dotimes (i n s)
                 (setq s (+ s i)))))
           (jit-spin-or-sum 10))",
    )
    .expect("setup failed");

    // Inside eval_sandboxed with fuel, calling the already-JITted huge loop MUST honor fuel!
    let err = vm
        .eval_sandboxed("(jit-spin-or-sum 1000000)", 250, false)
        .expect_err("sandboxed call must bypass Tier-2 JIT and hit fuel limit");
    assert_eq!(err.condition_type, "RESOURCE-LIMIT-EXCEEDED");
}

#[test]
fn p19_cross_function_inlining_and_redefinition_soundness() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            "(progn
               (setf sb-ext:*evaluator-mode* :compile)
               (defun p19-leaf (x) (+ x 1))
               (defun p19-mid (x) (p19-leaf (+ x 2)))
               (defun p19-outer (n)
                 (let ((s 0))
                   (dotimes (i n s)
                     (setq s (p19-mid s)))))
               ;; Non-inlined looping callee (has_backward_jump) -> exercises CallExtern BLR
               (defun p19-big-step (x)
                 (dotimes (i 1 (+ x 4))))
               (defun p19-big-caller (n)
                 (let ((s 0))
                   (dotimes (i n s)
                     (setq s (p19-big-step s)))))
               (let ((r1 (p19-outer 100))
                     (t1 (sb-ext:function-tier #'p19-outer))
                     (r-big (p19-big-caller 100))
                     (t-big (sb-ext:function-tier #'p19-big-caller)))
                 (defun p19-leaf (x) (+ x 10))
                 (defun p19-big-step (x) (+ x 5))
                 (let ((r2 (p19-outer 100))
                       (r-big2 (p19-big-caller 100)))
                   (list r1 t1 r2 r-big t-big r-big2))))",
        )
        .expect("cross-function JIT test failed");

    let items = vm.heap.list_to_vec(res).expect("list");
    let expected_tier = if cfg!(target_arch = "aarch64") {
        "2"
    } else {
        "1"
    };
    assert_eq!(vm.heap.prin1(items[0]), "300");
    assert_eq!(vm.heap.prin1(items[1]), expected_tier, "p19-outer tier");
    assert_eq!(
        vm.heap.prin1(items[2]),
        "1200",
        "redefined transitive leaf must invalidate outer JIT"
    );
    assert_eq!(vm.heap.prin1(items[3]), "400");
    assert_eq!(
        vm.heap.prin1(items[4]),
        expected_tier,
        "p19-big-caller tier"
    );
    assert_eq!(
        vm.heap.prin1(items[5]),
        "500",
        "redefined CallExtern callee must invalidate caller JIT"
    );
}

#[test]
fn p19_list_cons_car_cdr_jit_and_type_error_deopt() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            "(progn
               (setf sb-ext:*evaluator-mode* :compile)
               (defun p19-list-sum (n)
                 (let ((lst nil) (sum 0))
                   (dotimes (i n) (push i lst))
                   (dolist (x lst sum) (setq sum (+ sum x)))))
               (defun p19-car (x) (car x))
               (defun p19-cdr (x) (cdr x))
               (list (p19-list-sum 1000)
                     (sb-ext:function-tier #'p19-list-sum)
                     (p19-car nil)
                     (p19-cdr nil)))",
        )
        .expect("list JIT test failed");
    let items = vm.heap.list_to_vec(res).expect("list");
    let expected_tier = if cfg!(target_arch = "aarch64") {
        "2"
    } else {
        "1"
    };
    assert_eq!(vm.heap.prin1(items[0]), "499500");
    assert_eq!(vm.heap.prin1(items[1]), expected_tier, "p19-list-sum tier");
    assert_eq!(vm.heap.prin1(items[2]), "NIL");
    assert_eq!(vm.heap.prin1(items[3]), "NIL");

    // Non-list argument to JITted car/cdr must deopt cleanly and raise TYPE-ERROR!
    let err = vm
        .eval_str("(p19-car 42)")
        .expect_err("car of integer must signal TYPE-ERROR");
    match err {
        rucl_vm::ControlSignal::Condition(rep) => assert_eq!(rep.condition_type, "TYPE-ERROR"),
        other => panic!("expected TYPE-ERROR Condition, got {other:?}"),
    }

    // Sandboxed fuel limit must still catch list JIT functions!
    let err = vm
        .eval_sandboxed("(p19-list-sum 100000)", 250, false)
        .expect_err("sandbox must bypass list JIT and respect fuel");
    assert_eq!(err.condition_type, "RESOURCE-LIMIT-EXCEEDED");
}
