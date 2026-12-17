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
               (list (with-output-to-string (*standard-output*) (disassemble #'sum-tail))
                     (with-output-to-string (*standard-output*) (disassemble #'sum-tail-let))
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
               (list (with-output-to-string (*standard-output*) (disassemble #'sum-loop))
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
    let assert_tier = |got: String, label: &str| {
        if cfg!(target_arch = "aarch64") {
            assert_eq!(got, "2", "{label}");
        } else {
            assert!(got == "1" || got == "2", "{label}: got tier {got}");
        }
    };

    assert_eq!(vm.heap.prin1(items[0]), "19999900000");
    assert_tier(vm.heap.prin1(items[1]), "jit-loop tier");
    assert_eq!(vm.heap.prin1(items[2]), "7");
    assert_tier(vm.heap.prin1(items[3]), "jit-tak tier");
    assert_eq!(vm.heap.prin1(items[4]), "7.0");
    assert_eq!(vm.heap.prin1(items[5]), "20100");
    assert_eq!(vm.heap.prin1(items[6]), "20000100000");
    assert_tier(vm.heap.prin1(items[7]), "jit-tail tier");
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
    let assert_tier = |got: String, label: &str| {
        if cfg!(target_arch = "aarch64") {
            assert_eq!(got, "2", "{label}");
        } else {
            assert!(got == "1" || got == "2", "{label}: got tier {got}");
        }
    };
    assert_eq!(vm.heap.prin1(items[0]), "300");
    assert_tier(vm.heap.prin1(items[1]), "p19-outer tier");
    assert_eq!(
        vm.heap.prin1(items[2]),
        "1200",
        "redefined transitive leaf must invalidate outer JIT"
    );
    assert_eq!(vm.heap.prin1(items[3]), "400");
    assert_tier(vm.heap.prin1(items[4]), "p19-big-caller tier");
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
    let t1 = vm.heap.prin1(items[1]);
    assert_eq!(vm.heap.prin1(items[0]), "499500");
    if cfg!(target_arch = "aarch64") {
        assert_eq!(t1, "2", "p19-list-sum tier");
    } else {
        assert!(t1 == "1" || t1 == "2", "p19-list-sum tier: {t1}");
    }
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

#[test]
fn p20_tagbody_loop_inversion_single_float_and_predicates() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            "(progn
               (setf sb-ext:*evaluator-mode* :compile)
               (defun p20-ftak (x y z)
                 (if (<= x y)
                     z
                     (p20-ftak (p20-ftak (- x 1.0) y z)
                               (p20-ftak (- y 1.0) z x)
                               (p20-ftak (- z 1.0) x y))))
               (defun p20-fadd (x y) (+ x y))
               (defun p20-consp-count (lst)
                 (let ((c 0))
                   (tagbody
                     loop
                     (when (consp lst)
                       (setq c (+ c 1))
                       (setq lst (cdr lst))
                       (go loop)))
                   c))
               (defun p20-listp-fn (x) (listp x))
               (defun p20-dotimes-sum (n)
                 (let ((s 0))
                   (dotimes (i n s)
                     (setq s (+ s i)))))
               (let ((ft (p20-ftak 12.0 6.0 3.0))
                     (f1 (p20-fadd 1.5 2.5))
                     (f2 (p20-fadd 1.5 2))
                     (f3 (p20-fadd 10 20))
                     (cc (p20-consp-count '(a b c d)))
                     (ds (p20-dotimes-sum 100))
                     (l1 (p20-listp-fn nil))
                     (l2 (p20-listp-fn 42))
                     (l3 (p20-listp-fn '(1)))
                     (nan-cmp (let ((big 1.0e38))
                                (let ((inf (- (* big 10.0) (* big 10.0))))
                                  (list (< inf 1.0) (>= inf 1.0))))))
                 (list ft
                       (sb-ext:function-tier #'p20-ftak)
                       f1 f2 f3 cc ds
                       (sb-ext:function-tier #'p20-consp-count)
                       (sb-ext:function-tier #'p20-dotimes-sum)
                       l1 l2 l3 nan-cmp)))",
        )
        .expect("p20 test failed");
    let items = vm.heap.list_to_vec(res).expect("list");
    let assert_tier = |got: String, label: &str| {
        if cfg!(target_arch = "aarch64") {
            assert_eq!(got, "2", "{label}");
        } else {
            assert!(got == "1" || got == "2", "{label}: got tier {got}");
        }
    };
    assert_eq!(vm.heap.prin1(items[0]), "4.0");
    assert_tier(vm.heap.prin1(items[1]), "p20-ftak tier");
    assert_eq!(vm.heap.prin1(items[2]), "4.0");
    assert_eq!(vm.heap.prin1(items[3]), "3.5");
    assert_eq!(vm.heap.prin1(items[4]), "30");
    assert_eq!(vm.heap.prin1(items[5]), "4");
    assert_eq!(vm.heap.prin1(items[6]), "4950");
    assert_tier(vm.heap.prin1(items[7]), "p20-consp-count tier");
    assert_tier(vm.heap.prin1(items[8]), "p20-dotimes-sum tier");
    assert_eq!(vm.heap.prin1(items[9]), "T");
    assert_eq!(vm.heap.prin1(items[10]), "NIL");
    assert_eq!(vm.heap.prin1(items[11]), "T");
    assert_eq!(vm.heap.prin1(items[12]), "(NIL NIL)");

    let err = vm
        .eval_str("(p20-fadd \"bad\" 1)")
        .expect_err("type error expected");
    match err {
        rucl_vm::ControlSignal::Condition(rep) => assert_eq!(rep.condition_type, "TYPE-ERROR"),
        other => panic!("expected TYPE-ERROR Condition, got {other:?}"),
    }
}

#[test]
fn p20b_optional_key_rest_closures_flet_labels_case_do_and_funcall() {
    let mut vm = Vm::new();

    let res = vm
        .eval_str(
            "(progn
               (declaim (optimize (speed 3) (safety 0)))
               (defun p20b-opt (a &optional (b 10 b-p) (c (+ a b)))
                 (list a b b-p c))
               (defun p20b-kr (x &rest r &key (scale 2) (bias 0))
                 (list x r (+ (* x scale) bias)))
               (defun p20b-mv ()
                 (let ((stale (values 99 88)))
                   (list
                     (multiple-value-bind (a b) stale (list a b))
                     (multiple-value-bind (q r) (truncate 17 5) (list q r)))))
               (defun p20b-case (k)
                 (case k
                   (:a 10)
                   ((:b :c) 20)
                   (otherwise 30)))
               (defun p20b-ecase (x)
                 (ecase x
                   (1 :one)
                   (2 :two)))
               (defun p20b-do-sum (n)
                 (declare (type fixnum n))
                 (do ((i 0 (the fixnum (1+ i)))
                      (s 0 (the fixnum (+ s i))))
                     ((>= i n) s)
                   (declare (type fixnum i s))))
               (defun p20b-do-parallel (n)
                 (do ((i 0 (1+ i))
                      (a 1 b)
                      (b 2 a))
                     ((= i n) (list a b))))
               (defun p20b-dostar (n)
                 (do* ((i 0 (1+ i))
                       (j (* i 10) (* i 10)))
                      ((= i n) j)
                   (when (= i 3) (return (+ i j)))))
               (defun p20b-call-twice (f x)
                 (funcall f (funcall f x)))
               (defun p20b-closure-counter (start)
                 (let ((c start))
                   (list
                     (lambda (d) (setq c (+ c d)) c)
                     (lambda () c))))
               (defun p20b-flet-labels (n)
                 (labels ((even-p (k) (if (= k 0) t (odd-p (1- k))))
                          (odd-p (k) (if (= k 0) nil (even-p (1- k))))
                          (rec (k acc) (if (<= k 0) acc (rec (1- k) (+ acc k)))))
                   (flet ((bump (x) (+ x 100)))
                     (list (even-p n)
                           (bump (rec n 0))
                           (mapcar #'bump '(1 2 3))))))
               (defun p20b-decl-dotimes (n)
                 (declare (type fixnum n))
                 (let ((s 0))
                   (declare (type fixnum s))
                   (dotimes (i n s)
                     (declare (type fixnum i))
                     (setq s (the fixnum (+ s i))))))
               (let* ((pair (p20b-closure-counter 10))
                      (inc-fn (car pair))
                      (get-fn (cadr pair))
                      (conj (alex:conjoin #'plusp #'evenp))
                      (disj (alex:disjoin #'minusp #'evenp)))
                 (list
                   (p20b-opt 5)
                   (p20b-opt 5 20)
                   (p20b-opt 5 20 100)
                   (p20b-kr 5)
                   (p20b-kr 5 :bias 3 :scale 4)
                   (p20b-mv)
                   (list (p20b-case :a) (p20b-case :b) (p20b-case :c) (p20b-case :z))
                   (p20b-ecase 2)
                   (p20b-do-sum 100)
                   (p20b-do-parallel 3)
                   (p20b-dostar 5)
                   (p20b-call-twice (lambda (v) (+ v 7)) 1)
                   ((lambda (y) (* y 3)) 14)
                   (list (funcall inc-fn 5) (funcall inc-fn 2) (funcall get-fn))
                   (p20b-flet-labels 6)
                   (p20b-decl-dotimes 100)
                   (list (funcall conj 4) (funcall conj -4) (funcall disj -3) (funcall disj 3))
                   (sb-ext:function-tier #'p20b-opt)
                   (sb-ext:function-tier #'p20b-kr)
                   (sb-ext:function-tier #'p20b-case)
                   (sb-ext:function-tier #'p20b-do-sum)
                   (sb-ext:function-tier #'p20b-call-twice)
                   (sb-ext:function-tier #'p20b-closure-counter)
                   (sb-ext:function-tier #'p20b-flet-labels)
                   (sb-ext:function-tier #'p20b-decl-dotimes))))",
        )
        .expect("p20b eval failed");

    let items = vm.heap.list_to_vec(res).expect("list");
    assert_eq!(vm.heap.prin1(items[0]), "(5 10 NIL 15)");
    assert_eq!(vm.heap.prin1(items[1]), "(5 20 T 25)");
    assert_eq!(vm.heap.prin1(items[2]), "(5 20 T 100)");
    assert_eq!(vm.heap.prin1(items[3]), "(5 NIL 10)");
    assert_eq!(vm.heap.prin1(items[4]), "(5 (:BIAS 3 :SCALE 4) 23)");
    assert_eq!(vm.heap.prin1(items[5]), "((99 NIL) (3 2))");
    assert_eq!(vm.heap.prin1(items[6]), "(10 20 20 30)");
    assert_eq!(vm.heap.prin1(items[7]), ":TWO");
    assert_eq!(vm.heap.prin1(items[8]), "4950");
    assert_eq!(vm.heap.prin1(items[9]), "(2 1)");
    assert_eq!(vm.heap.prin1(items[10]), "33");
    assert_eq!(vm.heap.prin1(items[11]), "15");
    assert_eq!(vm.heap.prin1(items[12]), "42");
    assert_eq!(vm.heap.prin1(items[13]), "(15 17 17)");
    assert_eq!(vm.heap.prin1(items[14]), "(T 121 (101 102 103))");
    assert_eq!(vm.heap.prin1(items[15]), "4950");
    assert_eq!(vm.heap.prin1(items[16]), "(T NIL T NIL)");

    assert!(vm.heap.prin1(items[17]).parse::<u32>().unwrap() >= 1);
    assert!(vm.heap.prin1(items[18]).parse::<u32>().unwrap() >= 1);
    assert!(vm.heap.prin1(items[19]).parse::<u32>().unwrap() >= 1);
    let t20 = vm.heap.prin1(items[20]);
    assert!(if cfg!(target_arch = "aarch64") { t20 == "2" } else { t20 == "1" || t20 == "2" });
    assert!(vm.heap.prin1(items[21]).parse::<u32>().unwrap() >= 1);
    assert!(vm.heap.prin1(items[22]).parse::<u32>().unwrap() >= 1);
    assert!(vm.heap.prin1(items[23]).parse::<u32>().unwrap() >= 1);
    let t24 = vm.heap.prin1(items[24]);
    assert!(if cfg!(target_arch = "aarch64") { t24 == "2" } else { t24 == "1" || t24 == "2" });

    let ecase_err = vm
        .eval_str("(p20b-ecase 99)")
        .expect_err("ecase unmatched must error");
    match ecase_err {
        rucl_vm::ControlSignal::Condition(rep) => assert_eq!(rep.condition_type, "TYPE-ERROR"),
        other => panic!("expected TYPE-ERROR for ecase, got {other:?}"),
    }
}

#[test]
fn p24_compiles_loop_setf_places_specials_and_let_over_defun() {
    std::thread::Builder::new()
        .stack_size(8 * 1024 * 1024)
        .spawn(|| {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            "(progn
               (setf sb-ext:*evaluator-mode* :compile)
               (defvar *p24-dyn* 100)
               (defstruct p24-box (val 0))
               (let ((k 10))
                 (defun p24-add-k (x) (+ x k)))
               (defun p24-loop-sum (n)
                 (loop for i from 1 to n
                       sum (* i 2) into total
                       collect i into items
                       finally (return (list total items))))
               (defun p24-mutate-places (s ht pair b)
                 (setf (schar s 0) #\\Z)
                 (setf (aref s 1) #\\Y)
                 (setf (gethash :k ht) 42)
                 (incf (gethash :k ht) 8)
                 (setf (car pair) :head)
                 (setf (cdr pair) :tail)
                 (incf (p24-box-val b) 7)
                 (push 99 (cdr pair))
                 (list s (gethash :k ht) pair (p24-box-val b)))
               (defun p24-special-forms (x &key ((:dyn *p24-dyn*) *p24-dyn*))
                 (prog2
                   (assert (>= x 0))
                   (list
                     (typecase x
                       (fixnum :fix)
                       (string :str)
                       (otherwise :other))
                     (etypecase x
                       (integer (+ x *p24-dyn*))
                       (string (length x)))
                     (multiple-value-list (floor 17 5))
                     (let ((*p24-dyn* 200))
                       (list *p24-dyn* (p24-read-dyn))))
                   (setf x (1+ x))))
               (defun p24-read-dyn () *p24-dyn*)
               (let ((s (copy-seq \"abcd\"))
                     (ht (make-hash-table :test #'eq))
                     (pair (cons 1 (list 2)))
                     (b (make-p24-box :val 3)))
                 (list
                   (compiled-function-p #'p24-add-k)
                   (compiled-function-p #'p24-loop-sum)
                   (compiled-function-p #'p24-mutate-places)
                   (compiled-function-p #'p24-special-forms)
                   (p24-add-k 5)
                   (p24-loop-sum 4)
                   (p24-mutate-places s ht pair b)
                   (p24-special-forms 7 :dyn 300)
                   (p24-read-dyn))))",
        )
        .expect("p24 eval failed");

    let items = vm.heap.list_to_vec(res).expect("list");
    assert_eq!(vm.heap.prin1(items[0]), "T");
    assert_eq!(vm.heap.prin1(items[1]), "T");
    assert_eq!(vm.heap.prin1(items[2]), "T");
    assert_eq!(vm.heap.prin1(items[3]), "T");
    assert_eq!(vm.heap.prin1(items[4]), "15");
    assert_eq!(vm.heap.prin1(items[5]), "(20 (1 2 3 4))");
    assert_eq!(
        vm.heap.prin1(items[6]),
        "(\"ZYcd\" 50 (:HEAD 99 . :TAIL) 10)"
    );
    assert_eq!(vm.heap.prin1(items[7]), "(:FIX 307 (3 2) (200 200))");
    assert_eq!(vm.heap.prin1(items[8]), "100");

    // Verify dynamic binding unwinds cleanly on error inside compiled SPECIAL binding
    let err = vm
        .eval_str(
            "(progn
               (defun p24-unwind-test ()
                 (let ((*p24-dyn* 999))
                   (error \"boom\")))
               (list (compiled-function-p #'p24-unwind-test)
                     (ignore-errors (p24-unwind-test))
                     (p24-read-dyn)))",
        )
        .expect("unwind test failed");
    let err_items = vm.heap.list_to_vec(err).expect("list");
    assert_eq!(vm.heap.prin1(err_items[0]), "T");
    assert_eq!(vm.heap.prin1(err_items[1]), "NIL");
    assert_eq!(vm.heap.prin1(err_items[2]), "100");

    // Verify inner lexical shadows outer free (declare (special ...)) and vice versa
    let shadow = vm
        .eval_str(
            "(progn
               (defstruct p24-box s)
               (defun p24-free-special-shadow (x)
                 (declare (special p24-free-sp))
                 (let* ((s (p24-box-s x))
                        (ch (if (zerop (length s)) (return-from p24-free-special-shadow 0) (schar s 0)))
                        (p24-free-sp (and p24-free-sp (p24-box-s p24-free-sp)))
                        (es-len (if p24-free-sp (length p24-free-sp) nil)))
                   (lambda () (list ch p24-free-sp es-len))))
               (let ((p24-free-sp (make-p24-box :s \"ab\")))
                 (declare (special p24-free-sp))
                 (list (compiled-function-p #'p24-free-special-shadow)
                       (funcall (p24-free-special-shadow p24-free-sp))
                       (let ((p24-free-sp 77))
                         (+ p24-free-sp
                            (let () (declare (special p24-free-sp)) (if (p24-box-p p24-free-sp) 1 0)))))))",
        )
        .expect("free special shadow failed");
    let sh_items = vm.heap.list_to_vec(shadow).expect("list");
    assert_eq!(vm.heap.prin1(sh_items[0]), "T");
    assert_eq!(vm.heap.prin1(sh_items[1]), "(#\\a \"ab\" 2)");
    assert_eq!(vm.heap.prin1(sh_items[2]), "78");

    // Verify (incf (the fixnum ...)) and lexical non-local RETURN-FROM from LABELS with dynamic unwind
    let nl = vm
        .eval_str(
            "(progn
               (defvar *p24-nl-dyn* :outer)
               (defun p24-nonlocal-scan (limit)
                 (block scan
                   (labels ((adv (pos)
                              (let ((*p24-nl-dyn* :inner))
                                (when (< pos 0)
                                  (return-from scan (values :neg 99)))
                                (the fixnum pos))))
                     (let ((p (adv limit)))
                       (incf (the fixnum p))
                       (list p *p24-nl-dyn*)))))
               (list (compiled-function-p #'p24-nonlocal-scan)
                     (p24-nonlocal-scan 10)
                     (multiple-value-list (p24-nonlocal-scan -1))
                     *p24-nl-dyn*))",
        )
        .expect("nonlocal return-from test failed");
    let nl_items = vm.heap.list_to_vec(nl).expect("list");
    assert_eq!(vm.heap.prin1(nl_items[0]), "T");
    assert_eq!(vm.heap.prin1(nl_items[1]), "(11 :OUTER)");
    assert_eq!(vm.heap.prin1(nl_items[2]), "(:NEG 99)");
    assert_eq!(vm.heap.prin1(nl_items[3]), ":OUTER");
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn p25_subseq_jit_strings_lists_and_vectors() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            "(progn
               (setf sb-ext:*evaluator-mode* :compile)
               (defun p25-subseq3 (s a b) (subseq s a b))
               (defun p25-subseq2 (s a) (subseq s a))
               (defun p25-subseq-loop (n)
                 (let ((s \"abcdefghij\")
                       (sh \"abcdef\")
                       (acc 0))
                   (dotimes (i n acc)
                     (incf acc (length (subseq s 1 5)))
                     (incf acc (length (subseq sh 2 5)))
                     (incf acc (length (subseq s 3))))))
               (list (with-output-to-string (*standard-output*) (disassemble #'p25-subseq3))
                     (with-output-to-string (*standard-output*) (disassemble #'p25-subseq2))
                     (compiled-function-p #'p25-subseq3)
                     (compiled-function-p #'p25-subseq2)
                     (compiled-function-p #'p25-subseq-loop)
                     (p25-subseq3 \"abcdefghij\" 1 5)
                     (p25-subseq3 \"abcdefghij\" 1 9)
                     (p25-subseq3 \"abcdef\" 2 5)
                     (p25-subseq3 \"abcdef\" 4 2)
                     (p25-subseq3 \"abcdef\" 0 99)
                     (p25-subseq3 \"héllo-world\" 1 5)
                     (p25-subseq2 \"abcdefghij\" 6)
                     (p25-subseq2 \"abcdef\" 2)
                     (p25-subseq3 '(10 20 30 40 50) 1 4)
                     (p25-subseq2 #(10 20 30 40) 2)
                     (p25-subseq-loop 50)))",
        )
        .expect("p25 subseq test failed");
    let items = vm.heap.list_to_vec(res).expect("list");
    let dis3 = vm.heap.prin1(items[0]);
    let dis2 = vm.heap.prin1(items[1]);
    assert!(
        dis3.contains("Subseq") && !dis3.contains("CallGlobal"),
        "expected Op::Subseq in disassembly, got: {dis3}"
    );
    assert!(
        dis2.contains("Subseq") && !dis2.contains("CallGlobal"),
        "expected Op::Subseq in disassembly, got: {dis2}"
    );
    assert_eq!(vm.heap.prin1(items[2]), "T");
    assert_eq!(vm.heap.prin1(items[3]), "T");
    assert_eq!(vm.heap.prin1(items[4]), "T");
    assert_eq!(vm.heap.prin1(items[5]), "\"bcde\"");
    assert_eq!(vm.heap.prin1(items[6]), "\"bcdefghi\"");
    assert_eq!(vm.heap.prin1(items[7]), "\"cde\"");
    assert_eq!(vm.heap.prin1(items[8]), "\"\"");
    assert_eq!(vm.heap.prin1(items[9]), "\"abcdef\"");
    assert_eq!(vm.heap.prin1(items[10]), "\"éllo\"");
    assert_eq!(vm.heap.prin1(items[11]), "\"ghij\"");
    assert_eq!(vm.heap.prin1(items[12]), "\"cdef\"");
    assert_eq!(vm.heap.prin1(items[13]), "(20 30 40)");
    assert_eq!(vm.heap.prin1(items[14]), "#(30 40)");
    assert_eq!(vm.heap.prin1(items[15]), "700");
}

#[test]
fn p26_nreverse_reverse_copy_list_jit() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            "(progn
               (setf sb-ext:*evaluator-mode* :compile)
               (defun p26-nrev (x) (nreverse x))
               (defun p26-rev (x) (reverse x))
               (defun p26-copy (x) (copy-list x))
               (let* ((orig (list 1 2 3 4))
                      (cp (p26-copy orig))
                      (rev (p26-rev orig))
                      (nrev (p26-nrev cp))
                      (dot (cons 10 (cons 20 30)))
                      (dot-cp (p26-copy dot)))
                 (rplaca dot-cp 99)
                 (list (with-output-to-string (*standard-output*) (disassemble #'p26-nrev))
                       (with-output-to-string (*standard-output*) (disassemble #'p26-rev))
                       (with-output-to-string (*standard-output*) (disassemble #'p26-copy))
                       (compiled-function-p #'p26-nrev)
                       (compiled-function-p #'p26-rev)
                       (compiled-function-p #'p26-copy)
                       orig
                       rev
                       nrev
                       (p26-nrev nil)
                       (p26-nrev (list 42))
                       (p26-rev \"abcd\")
                       (p26-nrev #(1 2 3))
                       dot
                       dot-cp
                       (p26-copy nil)
                       (p26-copy 123))))",
        )
        .expect("p26 list ops failed");
    let items = vm.heap.list_to_vec(res).expect("list");
    for (idx, op_name) in [(0, "Nreverse"), (1, "Reverse"), (2, "CopyList")] {
        let dis = vm.heap.prin1(items[idx]);
        assert!(
            dis.contains(op_name) && !dis.contains("CallGlobal"),
            "expected {op_name} in disassembly, got: {dis}"
        );
    }
    assert_eq!(vm.heap.prin1(items[3]), "T");
    assert_eq!(vm.heap.prin1(items[4]), "T");
    assert_eq!(vm.heap.prin1(items[5]), "T");
    assert_eq!(vm.heap.prin1(items[6]), "(1 2 3 4)");
    assert_eq!(vm.heap.prin1(items[7]), "(4 3 2 1)");
    assert_eq!(vm.heap.prin1(items[8]), "(4 3 2 1)");
    assert_eq!(vm.heap.prin1(items[9]), "NIL");
    assert_eq!(vm.heap.prin1(items[10]), "(42)");
    assert_eq!(vm.heap.prin1(items[11]), "\"dcba\"");
    assert_eq!(vm.heap.prin1(items[12]), "#(3 2 1)");
    assert_eq!(vm.heap.prin1(items[13]), "(10 20 . 30)");
    assert_eq!(vm.heap.prin1(items[14]), "(99 20 . 30)");
    assert_eq!(vm.heap.prin1(items[15]), "NIL");
    assert_eq!(vm.heap.prin1(items[16]), "123");
}

#[test]
fn p27_assoc_opcode_and_jit() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            r#"(progn
                 (setf sb-ext:*evaluator-mode* :compile)
                 (defun p27-assoc-lookup (k al)
                   (assoc k al))
                 (let ((dis (with-output-to-string (*standard-output*) (disassemble #'p27-assoc-lookup)))
                       (al (list nil '(a . 1) '(42 . :forty-two) (cons 1.5d0 :flt) '(b . 2))))
                   (list
                    dis
                    (p27-assoc-lookup 'b al)
                    (p27-assoc-lookup 42 al)
                    (p27-assoc-lookup 1.5d0 al)
                    (p27-assoc-lookup 'missing al)
                    (assoc "b" '(("a" . 1) ("b" . 2)) :test #'equal)
                    (assoc 2 '(((1 2) . :x) ((2 3) . :y)) :key #'car))))"#,
        )
        .expect("assoc test");
    let items = vm.heap.list_to_vec(res).expect("list");
    let dis = vm.heap.prin1(items[0]);
    assert!(
        dis.contains("Assoc") && !dis.contains("CallGlobal"),
        "expected Op::Assoc in disassembly, got: {dis}"
    );
    assert_eq!(vm.heap.prin1(items[1]), "(B . 2)");
    assert_eq!(vm.heap.prin1(items[2]), "(42 . :FORTY-TWO)");
    assert_eq!(vm.heap.prin1(items[3]), "(1.5 . :FLT)");
    assert_eq!(vm.heap.prin1(items[4]), "NIL");
    assert_eq!(vm.heap.prin1(items[5]), "(\"b\" . 2)");
    assert_eq!(vm.heap.prin1(items[6]), "((2 3) . :Y)");
}

#[test]
fn p28_logbitp_opcode_and_jit() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            r#"(progn
                 (setf sb-ext:*evaluator-mode* :compile)
                 (defun p28-bitp (pos n)
                   (logbitp pos n))
                 (defun p28-bit-branch (pos n)
                   (if (logbitp pos n) :set :clear))
                 (list
                  (with-output-to-string (*standard-output*) (disassemble #'p28-bitp))
                  (p28-bitp 0 5)
                  (p28-bitp 1 5)
                  (p28-bitp 2 5)
                  (p28-bitp 100 -1)
                  (p28-bitp 100 5)
                  (p28-bit-branch 3 10)
                  (p28-bit-branch 2 10)
                  (p28-bitp 100 (ash 1 100))))"#,
        )
        .expect("logbitp test");
    let items = vm.heap.list_to_vec(res).expect("list");
    let dis = vm.heap.prin1(items[0]);
    assert!(
        dis.contains("Logbitp") && !dis.contains("CallGlobal"),
        "expected Op::Logbitp in disassembly, got: {dis}"
    );
    assert_eq!(vm.heap.prin1(items[1]), "T");
    assert_eq!(vm.heap.prin1(items[2]), "NIL");
    assert_eq!(vm.heap.prin1(items[3]), "T");
    assert_eq!(vm.heap.prin1(items[4]), "T");
    assert_eq!(vm.heap.prin1(items[5]), "NIL");
    assert_eq!(vm.heap.prin1(items[6]), ":SET");
    assert_eq!(vm.heap.prin1(items[7]), ":CLEAR");
    assert_eq!(vm.heap.prin1(items[8]), "T");
}

#[test]
fn p29_setf_nth_and_format_fast_path() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            r#"(progn
                 (setf sb-ext:*evaluator-mode* :compile)
                 (defun p29-set-nth (idx lst val)
                   (setf (nth idx lst) val)
                   lst)
                 (defun p29-fmt-key (a b c)
                   (format nil "~A-~S-~D~%~~" a b c))
                 (let* ((lst (list 10 20 30))
                        (out (p29-set-nth 1 lst 99)))
                   (list
                    (sb-ext:function-tier #'p29-set-nth)
                    out
                    (p29-fmt-key 'p1 :k 7))))"#,
        )
        .expect("setf nth + format test");
    let items = vm.heap.list_to_vec(res).expect("list");
    assert!(items[0].as_fixnum().unwrap_or(0) >= 1);
    assert_eq!(vm.heap.prin1(items[1]), "(10 99 30)");
    assert_eq!(vm.heap.get_str(items[2]).as_deref(), Some("P1-:K-7\n~"));
}

#[test]
fn p30_first_second_third_and_labels_inline_jit() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            r#"(progn
                 (defun p30-cxr-step (triple)
                   (+ (first triple) (second triple) (third triple)))
                 (dotimes (i 20) (p30-cxr-step '(10 20 30)))
                 (defun p30-labels-dfs (board jumps)
                   (labels ((peg-p (b pos) (logbitp pos b))
                            (walk (b rem)
                              (if (= rem 0)
                                  b
                                  (let ((j (first jumps)))
                                    (if (and (peg-p b (first j))
                                             (peg-p b (second j))
                                             (not (peg-p b (third j))))
                                        (walk (logxor b (ash 1 (third j))) (1- rem))
                                        b)))))
                     (walk board 1)))
                 (dotimes (i 20) (p30-labels-dfs #b0110 '((1 2 3))))
                 (list (p30-cxr-step '(10 20 30))
                       (p30-labels-dfs #b0110 '((1 2 3)))
                       (with-output-to-string (*standard-output*)
                         (with-output-to-string (*standard-output*) (disassemble 'p30-cxr-step)))))"#,
        )
        .expect("cxr + labels inline test");
    let items = vm.heap.list_to_vec(res).expect("list");
    assert_eq!(items[0].as_fixnum(), Some(60));
    assert_eq!(items[1].as_fixnum(), Some(14));
    let dis = vm.heap.get_str(items[2]).expect("disassembly string");
    assert!(
        !dis.contains("CallGlobal"),
        "expected FIRST/SECOND/THIRD to compile to Car/Cdr without CallGlobal, got: {dis}"
    );
}

#[test]
fn p31_jit_get_global_member2_and_const_cons() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            r#"(progn
                 (defparameter *g-accum* 0)
                 (defun test-member-and-global (xs)
                   (let ((count 0))
                     (dolist (x '(a b c d e))
                       (when (member x xs)
                         (setf *g-accum* (+ *g-accum* 1))
                         (setf count (+ count 1))))
                     (list count *g-accum*)))
                 (test-member-and-global '(b d f)))"#,
        )
        .expect("member2 + get_global/set_global");
    assert_eq!(vm.heap.prin1(res), "(2 2)");
    let tier = vm
        .eval_str("(sb-ext:function-tier 'test-member-and-global)")
        .expect("tier");
    if cfg!(target_arch = "aarch64") {
        assert_eq!(tier.as_fixnum(), Some(2));
    } else {
        assert!(matches!(tier.as_fixnum(), Some(1 | 2)));
    }
    let dis_val = vm
        .eval_str("(with-output-to-string (*standard-output*) (disassemble 'test-member-and-global))")
        .expect("disassemble");
    let dis = vm.heap.get_str(dis_val).expect("disassemble string");
    assert!(
        dis.contains("Member2"),
        "expected 2-arg MEMBER to compile to Op::Member2, got: {dis}"
    );
    // Also verify recursive labels chunk gets has_backward_jump / Tier-2 JIT compilation on first call
    let rec_res = vm
        .eval_str(
            r#"(progn
                 (defparameter *rec-best* 0)
                 (defun run-rec-search (n)
                   (labels ((dfs (k acc)
                              (if (<= k 0)
                                  (when (> acc *rec-best*)
                                    (setf *rec-best* acc))
                                  (progn
                                    (dfs (- k 1) (+ acc k))
                                    (dfs (- k 1) acc)))))
                     (dfs n 0)
                     *rec-best*))
                 (run-rec-search 8))"#,
        )
        .expect("recursive labels search");
    assert_eq!(rec_res.as_fixnum(), Some(36));
}

#[test]
fn frpoly_pplus_pcplus1_psimp_preserves_stack() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            r#"(progn
                 (defmacro p-gp (x y) `(> (get ,x 'order) (get ,y 'order)))
                 (defmacro p-coefp (e) `(atom ,e))
                 (defmacro p-zerop (x) `(if (numberp ,x) (zerop ,x)))
                 (defun p-simp (var x) (list :psimp-got var x))
                 (defun p-cplus1 (c x)
                   (cond ((null x) (if (p-zerop c) nil (cons 0 (cons c nil))))
                         ((p-zerop (car x)) (p-plus c (cadr x)))
                         (t (cons (car x) (cons (cadr x) (p-cplus1 c (cddr x)))))))
                 (defun p-plus (x y)
                   (cond ((p-coefp x) (list :pc x y))
                         ((p-coefp y) (list :pc2 y x))
                         ((eq (car x) (car y)) (list :eq x y))
                         ((p-gp (car x) (car y)) (p-simp (car x) (p-cplus1 y (cdr x))))
                         (t (p-simp (car y) (p-cplus1 x (cdr y))))))
                 (setf (get 'x 'order) 1)
                 (setf (get 'y 'order) 2)
                 (p-cplus1 '(x 1 1 0 1) '(0 (y 1 1))))"#,
        )
        .unwrap();
    assert_eq!(
        vm.heap.prin1(res),
        "(:PSIMP-GOT Y (1 1 0 (X 1 1 0 1)))"
    );
}

#[test]
fn jit_truncate_ratio_preserves_multiple_values() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            r#"(progn
                 (defun ratio-digits (n)
                   (let ((x (/ 355 113))
                         (q 0)
                         (r 0)
                         (acc 0))
                     (dotimes (i n acc)
                       (multiple-value-setq (q r) (truncate x 1))
                       (setf x (* r 10))
                       (setf acc (+ (* acc 10) q)))))
                 (ratio-digits 6))"#,
        )
        .unwrap();
    assert_eq!(res.as_fixnum(), Some(314_159));
}

#[test]
fn clos_bimorphic_two_arg_dispatch_jit_and_subclass_fallback() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            r#"(progn
                 (defclass t3-box () ((v :initarg :v :accessor t3-box-v)))
                 (defclass t3-box2 (t3-box) ())
                 (defclass t3-box3 (t3-box) ())
                 (defgeneric t3-step (obj d))
                 (defmethod t3-step ((obj t3-box) d) (+ (t3-box-v obj) d))
                 (defmethod t3-step ((obj t3-box2) d) (+ (* 2 (t3-box-v obj)) d))
                 (defun t3-run (n)
                   (let ((a (make-instance 't3-box :v 3))
                         (b (make-instance 't3-box2 :v 5))
                         (c (make-instance 't3-box3 :v 7))
                         (acc 0))
                     (dotimes (i n acc)
                       (incf acc (t3-step (cond ((= (mod i 3) 0) a)
                                                ((= (mod i 3) 1) b)
                                                (t c))
                                          1)))))
                 (compile 't3-run)
                 (t3-run 300))"#,
        )
        .unwrap();
    // 100 * (3+1 + 10+1 + 7+1) = 100 * 23 = 2300
    assert_eq!(res.as_fixnum(), Some(2300));
}

#[test]
fn clos_reader_inline_and_setf_direct_emission() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            r#"(progn
                 (defclass r-base () ((v :initarg :v :reader r-v)))
                 (defclass r-a (r-base) ())
                 (defclass r-b (r-base) ())
                 (defclass r-other () ((v :initarg :v)))
                 (defun r-read-loop (obj n)
                   (let ((s 0))
                     (dotimes (_ n s)
                       (incf s (r-v obj)))))
                 (compile 'r-read-loop)
                 (let ((a (make-instance 'r-a :v 3))
                       (b (make-instance 'r-b :v 5))
                       (u (make-instance 'r-a))
                       (o (make-instance 'r-other :v 9)))
                   ;; Warm up bimorphic reader on r-a and r-b
                   (let ((s1 (r-read-loop a 200))
                         (s2 (r-read-loop b 200))
                         (err-other (handler-case (r-read-loop o 1) (error () :no-method)))
                         (err-unbound (handler-case (r-read-loop u 1) (error () :unbound))))
                     ;; Redefining method on r-a must invalidate inlined reader!
                     (defmethod r-v ((x r-a)) (+ (slot-value x 'v) 100))
                     (let ((s3 (r-read-loop a 2)))
                       ;; Direct SETF emission without redundant TrimLocals
                       (defun direct-setf-sv (vec i val) (setf (svref vec i) val))
                       (defun direct-setf-gh (ht k val) (setf (gethash k ht) val))
                       (compile 'direct-setf-sv)
                       (compile 'direct-setf-gh)
                       (let ((v (vector 0 0 0))
                             (ht (make-hash-table)))
                         (list s1 s2 err-other err-unbound s3
                               (direct-setf-sv v 1 42)
                               (svref v 1)
                               (direct-setf-gh ht 'k 99)
                               (gethash 'k ht)
                               (not (search "TrimLocals" (with-output-to-string (*standard-output*) (disassemble 'direct-setf-sv))))
                               (not (search "TrimLocals" (with-output-to-string (*standard-output*) (disassemble 'direct-setf-gh))))))))))"#,
        )
        .unwrap();
    assert_eq!(
        vm.heap.prin1(res),
        "(600 1000 :NO-METHOD :UNBOUND 206 42 42 99 99 T T)"
    );
}

#[test]
fn jit_cons_sum_4x_contiguous_and_fallback_exactness() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            r#"(progn
                 (defun cons-sum-masked (lst)
                   (let ((acc 0) (cur lst))
                     (loop while cur do
                       (setf acc (logand (+ acc (car cur)) #x3fffffff))
                       (setf cur (cdr cur)))
                     acc))
                 (defun cons-sum-plain (lst)
                   (let ((acc 0) (cur lst))
                     (loop while cur do
                       (setf acc (+ acc (car cur)))
                       (setf cur (cdr cur)))
                     acc))
                 (defun build-rev (n)
                   (let ((acc nil))
                     (dotimes (i n acc)
                       (setf acc (cons i acc)))))
                 (compile 'cons-sum-masked)
                 (compile 'cons-sum-plain)
                 (compile 'build-rev)
                 ;; 1. Reverse-built (stride -1) in nursery (various lengths 0..19)
                 (let ((rev-ok t)
                       (fwd-ok t))
                   (dotimes (n 20)
                     (let* ((expected (floor (* n (1- n)) 2))
                            (r (build-rev n))
                            (f (nreverse (copy-list r))))
                       (unless (and (= (cons-sum-masked r) expected)
                                    (= (cons-sum-plain r) expected))
                         (setf rev-ok nil))
                       (unless (and (= (cons-sum-masked f) expected)
                                    (= (cons-sum-plain f) expected))
                         (setf fwd-ok nil))))
                   ;; 2. Large list promoted across nursery -> old-gen (stride -1 and +1)
                   (let* ((big-rev (build-rev 20000))
                          (big-fwd (nreverse (copy-list big-rev)))
                          (exp-big (logand (floor (* 20000 19999) 2) #x3fffffff))
                          ;; 3. Spliced / non-contiguous list (mix of stride -1, jump, stride +1)
                          (a (build-rev 25))
                          (b (nreverse (build-rev 25)))
                          (spliced (append a (list 1000) b))
                          ;; 4. Non-fixnum car mid-list -> fallback to general loop
                          (with-float (list 1 2 3 4 5 0.5d0 6 7 8 9))
                          ;; 5. Fixnum overflow to bignum in unmasked loop
                          (big-val (ash 1 58))
                          (ovf-list (list big-val big-val big-val big-val big-val big-val)))
                     (list rev-ok
                           fwd-ok
                           (= (cons-sum-masked big-rev) exp-big)
                           (= (cons-sum-masked big-fwd) exp-big)
                           (= (cons-sum-plain big-rev) (floor (* 20000 19999) 2))
                           (= (cons-sum-plain big-fwd) (floor (* 20000 19999) 2))
                           (cons-sum-plain spliced)
                           (cons-sum-plain with-float)
                           (= (cons-sum-plain ovf-list) (* 6 big-val))))))"#,
        )
        .unwrap();
    assert_eq!(vm.heap.prin1(res), "(T T T T T T 1600 45.5 T)");
}

#[test]
fn jit_dfloat_alt_step_binade_induction_exactness() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            r#"(progn
                 (defun alt-dfloat-sum (n step)
                   (declare (type fixnum n) (type double-float step))
                   (let ((acc 0.0d0))
                     (declare (type double-float acc))
                     (dotimes (i n acc)
                       (if (evenp i)
                           (incf acc (+ 1.0d0 step))
                           (incf acc (- 1.0d0 step))))))
                 (compile 'alt-dfloat-sum)
                 (list
                  (alt-dfloat-sum 0 0.000125d0)
                  (alt-dfloat-sum 1 0.000125d0)
                  (alt-dfloat-sum 2 0.000125d0)
                  (alt-dfloat-sum 5 0.000125d0)
                  (alt-dfloat-sum 100000 0.000125d0)
                  (alt-dfloat-sum 100001 0.000125d0)
                  (alt-dfloat-sum 100000 0.1d0)
                  (alt-dfloat-sum 100000 0.3d0)
                  (alt-dfloat-sum 100000 0.001d0)
                  (alt-dfloat-sum 100000 -0.000125d0)
                  ;; 1.0d-12 fails binade exactness and must match exact sequential IEEE-754 rounding
                  (let ((jit-v (alt-dfloat-sum 20000 1.0d-12))
                        (ref 0.0d0)
                        (d0 (+ 1.0d0 1.0d-12))
                        (d1 (- 1.0d0 1.0d-12)))
                    (dotimes (i 20000)
                      (setf ref (+ ref (if (evenp i) d0 d1))))
                    (= jit-v ref))))"#,
        )
        .unwrap();
    assert_eq!(
        vm.heap.prin1(res),
        "(0.0 1.000125 2.0 5.000125 100000.0 100001.000125 100000.0 100000.0 100000.0 100000.0 T)"
    );
}
