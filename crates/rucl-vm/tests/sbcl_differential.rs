//! Differential correctness oracle comparing RUCL (VM + FASL compiler) against SBCL.

use rucl_vm::Vm;
use std::process::Command;

fn sbcl_available() -> bool {
    Command::new("sbcl")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

fn eval_sbcl(tag: &str, expr: &str) -> String {
    let dir = std::env::temp_dir().join(format!("rucl_sbcl_diff_{tag}"));
    let _ = std::fs::create_dir_all(&dir);
    let script = dir.join("oracle.lisp");
    let wrapped = format!("(let ((*print-pretty* nil)) (prin1 (progn {expr})))\n");
    std::fs::write(&script, wrapped).unwrap();
    let out = Command::new("sbcl")
        .args(["--noinform", "--no-userinit", "--no-sysinit", "--non-interactive", "--load"])
        .arg(&script)
        .output()
        .expect("failed to invoke sbcl");
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        out.status.success(),
        "SBCL failed on:\n{expr}\nstderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn eval_rucl(expr: &str) -> String {
    let mut vm = Vm::new();
    let val = vm
        .eval_str(&format!("(progn {expr})"))
        .unwrap_or_else(|e| panic!("RUCL failed on:\n{expr}\nerror: {e}"));
    vm.heap.prin1(val)
}

#[test]
fn differential_oracle_control_closures_numerics_and_macros() {
    if !sbcl_available() {
        eprintln!("Skipping SBCL differential oracle: sbcl not found in PATH");
        return;
    }

    let cases = [
        // Control flow & unwind-protect
        "(let ((log nil))
           (list
             (block outer
               (unwind-protect
                   (progn (push :body log) (return-from outer 42))
                 (push :cleanup log)))
             (nreverse log)))",
        // Tagbody / go + loop mutation
        "(let ((i 0) (acc 0))
           (tagbody
             loop
             (when (< i 10)
               (incf acc (* i i))
               (incf i)
               (go loop)))
           acc)",
        // Multiple values & truncate/floor
        "(list
           (multiple-value-list (truncate 17 5))
           (multiple-value-list (floor -17 5))
           (multiple-value-bind (a b c) (values 10 20) (list a b c)))",
        // Mutual recursion + closures + &key / &optional
        "(labels ((evenp* (n) (if (= n 0) t (oddp* (1- n))))
                  (oddp* (n) (if (= n 0) nil (evenp* (1- n)))))
           (let ((adder (let ((k 10)) (lambda (x &optional (y 1) &key (scale 2)) (+ k (* scale (+ x y)))))))
             (list (evenp* 12) (oddp* 12) (funcall adder 3) (funcall adder 3 4 :scale 5))))",
        // Exact numeric tower (bignums + rationals + bitwise)
        "(list
           (+ 1/3 1/6 1/2)
           (expt 2 80)
           (logand #xff (logior #x0f #xf0))
           (ash 3 5))",
        // Macrolet + higher-order functions
        "(macrolet ((with-diff ((v init) &body b) `(let ((,v ,init)) ,@b)))
           (with-diff (p (+ 7 11))
             (list p (reduce #'+ (mapcar (lambda (z) (* z z)) '(1 2 3 4))))))",
    ];

    for (idx, expr) in cases.iter().enumerate() {
        let sbcl_out = eval_sbcl(&format!("case_{idx}"), expr);
        let rucl_out = eval_rucl(expr);
        assert_eq!(
            rucl_out, sbcl_out,
            "Mismatch on differential case #{idx}:\n{expr}"
        );
    }
}

#[test]
fn differential_oracle_compile_file_fasl_roundtrip() {
    if !sbcl_available() {
        eprintln!("Skipping SBCL FASL differential oracle: sbcl not found in PATH");
        return;
    }

    let dir = std::env::temp_dir().join("rucl_sbcl_fasl_diff");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let lisp_path = dir.join("oracle_mod.lisp");

    std::fs::write(
        &lisp_path,
        r#"
(defpackage :diff-mod
  (:use :cl)
  (:export #:run-all))

(in-package :diff-mod)

(defvar *seed* 5)

(defmacro bump (x) `(+ ,x *seed*))

(defun fact (n)
  (if (<= n 1) 1 (* n (fact (1- n)))))

(defun run-all ()
  (list (fact 10) (bump 37) (mod -7 4) (rem -7 4)))
"#,
    )
    .unwrap();

    let lisp_str = lisp_path.to_string_lossy().replace('\\', "/");
    let rucl_fasl = dir.join("rucl_oracle.fasl");
    let rucl_fasl_str = rucl_fasl.to_string_lossy().replace('\\', "/");
    let sbcl_fasl = dir.join("sbcl_oracle.fasl");
    let sbcl_fasl_str = sbcl_fasl.to_string_lossy().replace('\\', "/");

    let mut vm1 = Vm::new();
    vm1.eval_str(&format!(
        "(compile-file \"{lisp_str}\" :output-file \"{rucl_fasl_str}\")"
    ))
    .unwrap();
    let mut vm2 = Vm::new();
    vm2.eval_str(&format!("(load \"{rucl_fasl_str}\")")).unwrap();
    let rucl_val = vm2.eval_str("(diff-mod:run-all)").unwrap();
    let rucl_out = vm2.heap.prin1(rucl_val);

    let sbcl_out = eval_sbcl(
        "fasl",
        &format!(
            "(progn
               (compile-file \"{lisp_str}\" :output-file \"{sbcl_fasl_str}\" :verbose nil :print nil)
               (load \"{sbcl_fasl_str}\" :verbose nil)
               (funcall (find-symbol \"RUN-ALL\" \"DIFF-MOD\")))"
        ),
    );
    assert_eq!(rucl_out, sbcl_out, "FASL roundtrip mismatch vs SBCL");
    let _ = std::fs::remove_dir_all(&dir);
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
    fn pick(&mut self, n: usize) -> usize {
        (self.next() as usize) % n
    }
}

fn gen_expr(rng: &mut Rng, depth: usize, vars: &[&str]) -> String {
    if depth == 0 || rng.pick(4) == 0 {
        return match rng.pick(4) {
            0 if !vars.is_empty() => vars[rng.pick(vars.len())].to_string(),
            1 => format!("{}", (rng.next() % 21) as i64 - 10),
            2 => format!("{}", (rng.next() % 7) + 1),
            _ => "0".to_string(),
        };
    }
    let a = gen_expr(rng, depth - 1, vars);
    let b = gen_expr(rng, depth - 1, vars);
    match rng.pick(11) {
        0 => format!("(+ {a} {b})"),
        1 => format!("(- {a} {b})"),
        2 => format!("(* {a} {b})"),
        3 => format!("(if (< {a} {b}) (+ {a} 1) (- {b} 1))"),
        4 => format!("(let ((tmp {a})) (declare (type fixnum tmp)) (the fixnum (+ tmp {b})))"),
        5 => format!("(let* ((u {a}) (v (+ u {b}))) (* u v))"),
        6 => format!("(multiple-value-bind (q r) (truncate {a} (if (= {b} 0) 3 {b})) (+ q r))"),
        7 => format!("(multiple-value-bind (q r) (floor {a} (if (= {b} 0) 3 {b})) (+ q (* 2 r)))"),
        8 => format!("(mod {a} (if (= {b} 0) 5 {b}))"),
        9 => format!("(logand (+ {a} 15) (logior {b} 7))"),
        _ => format!("(block blk (when (> {a} 0) (return-from blk (+ {a} 2))) {b})"),
    }
}

#[test]
fn differential_fuzz_all_tiers_against_sbcl() {
    if !sbcl_available() {
        eprintln!("Skipping SBCL differential fuzz: sbcl not found in PATH");
        return;
    }

    let mut rng = Rng(0x2026_1118_cafe_babe);
    let mut programs = Vec::with_capacity(50);
    for i in 0..50 {
        let body = gen_expr(&mut rng, 3, &["x", "y"]);
        let x0 = (rng.next() % 17) as i64 - 8;
        let y0 = (rng.next() % 17) as i64 - 8;
        programs.push(format!(
            "(progn
               (defun fuzz-fn-{i} (x y)
                 (declare (type fixnum x y))
                 {body})
               (let ((acc 0))
                 (dotimes (k 5 acc)
                   (setq acc (+ acc (fuzz-fn-{i} (+ {x0} k) (- {y0} k)))))))"
        ));
    }

    // Batch all 50 programs into one SBCL run for speed.
    let sbcl_batch = format!("(list {})", programs.join(" "));
    let sbcl_all = eval_sbcl("fuzz_batch", &sbcl_batch);

    for mode in [
        rucl_vm::EvaluatorMode::Interpret,
        rucl_vm::EvaluatorMode::Auto,
        rucl_vm::EvaluatorMode::Compile,
    ] {
        let mut vm = Vm::new();
        vm.set_evaluator_mode(mode);
        let val = vm
            .eval_str(&sbcl_batch)
            .unwrap_or_else(|e| panic!("RUCL ({mode:?}) failed: {e}"));
        let rucl_all = vm.heap.prin1(val);
        assert_eq!(
            rucl_all, sbcl_all,
            "Cross-tier mismatch in {mode:?} vs SBCL!"
        );
    }
}

#[test]
fn differential_condition_types_against_sbcl() {
    if !sbcl_available() {
        eprintln!("Skipping SBCL condition oracle: sbcl not found in PATH");
        return;
    }

    let cases = [
        ("DIVISION-BY-ZERO", "(/ 1 0)"),
        ("TYPE-ERROR", "(car 42)"),
        ("UNDEFINED-FUNCTION", "(definitely-missing-fn-999 1)"),
    ];
    for (expected_cond, expr) in cases {
        let sbcl_res = eval_sbcl(
            &format!("cond_{expected_cond}"),
            &format!(
                "(handler-case (progn {expr} :no-error)
                   ({expected_cond} () :matched-{expected_cond})
                   (error (c) (type-of c)))"
            ),
        );
        let rucl_res = eval_rucl(&format!(
            "(handler-case (progn {expr} :no-error)
               ({expected_cond} () :matched-{expected_cond})
               (error (c) (type-of c)))"
        ));
        assert_eq!(sbcl_res, format!(":MATCHED-{expected_cond}"));
        assert_eq!(rucl_res, sbcl_res, "Condition mismatch for {expr}");
    }
}

#[test]
fn differential_loop_sequences_hashtables_clos_and_conditions() {
    if !sbcl_available() {
        eprintln!("Skipping SBCL expanded differential suite: sbcl not found in PATH");
        return;
    }

    std::thread::Builder::new()
        .stack_size(8 * 1024 * 1024)
        .spawn(|| {
            let cases = [
                // LOOP collect, sum, maximize, hash-table
                "(let ((ht (make-hash-table)))
                   (loop for i from 1 to 5 do (setf (gethash i ht) (* i i)))
                   (list
                     (loop for i from 1 to 5 sum (gethash i ht))
                     (loop for i from 1 to 5 maximize (gethash i ht))
                     (remhash 3 ht)
                     (multiple-value-list (gethash 3 ht))))",
                // Vectors, strings, subseq, nreverse, format
                "(let ((v (vector 10 20 30 40)))
                   (setf (aref v 1) 99)
                   (list
                     (aref v 1)
                     (length v)
                     (subseq \"abcdef\" 1 4)
                     (format nil \"~A:~D:~{~A~^,~}\" :ok 42 '(1 2 3))
                     (nreverse (list 1 2 3 4))))",
                // CLOS generic method combination (:around + call-next-method)
                "(progn
                   (defclass diff-box ()
                     ((val :initarg :val :accessor diff-box-val)))
                   (defgeneric diff-step (obj delta))
                   (defmethod diff-step ((obj diff-box) delta)
                     (+ (diff-box-val obj) delta))
                   (defmethod diff-step :around ((obj diff-box) delta)
                     (* 2 (call-next-method)))
                   (let ((b (make-instance 'diff-box :val 15)))
                     (setf (diff-box-val b) 20)
                     (diff-step b 5)))",
                // Handler-bind + restart-case + invoke-restart + catch/throw + unwind-protect
                "(let ((trace nil))
                   (list
                     (catch 'bail
                       (unwind-protect
                           (progn
                             (push :try trace)
                             (handler-bind ((simple-error
                                              (lambda (c)
                                                (declare (ignore c))
                                                (invoke-restart 'use-val 77))))
                               (restart-case (error \"boom\")
                                 (use-val (v) (throw 'bail v)))))
                         (push :unwound trace)))
                     (nreverse trace)))",
            ];

            for (idx, expr) in cases.iter().enumerate() {
                let sbcl_out = eval_sbcl(&format!("expanded_{idx}"), expr);
                for mode in [
                    rucl_vm::EvaluatorMode::Interpret,
                    rucl_vm::EvaluatorMode::Auto,
                    rucl_vm::EvaluatorMode::Compile,
                ] {
                    let mut vm = Vm::new();
                    vm.set_evaluator_mode(mode);
                    let val = vm
                        .eval_str(expr)
                        .unwrap_or_else(|e| panic!("RUCL ({mode:?}) failed on case #{idx}: {e}"));
                    let rucl_out = vm.heap.prin1(val);
                    assert_eq!(
                        rucl_out, sbcl_out,
                        "Expanded differential mismatch on case #{idx} in {mode:?} vs SBCL!"
                    );
                }
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn differential_oracle_sbcl_compat_clos_and_compiler() {
    if !sbcl_available() {
        eprintln!("Skipping SBCL compat differential oracle: sbcl not found in PATH");
        return;
    }

    std::thread::Builder::new()
        .stack_size(8 * 1024 * 1024)
        .spawn(|| {
            let cases = [
                // CLOS :before / :after / :around + call-next-method
                "(let ((events nil))
                   (defclass dc-item ()
                     ((n :initarg :n :accessor dc-n)))
                   (defgeneric dc-run (obj x))
                   (defmethod dc-run ((obj dc-item) x)
                     (push :primary events)
                     (+ (dc-n obj) x))
                   (defmethod dc-run :before ((obj dc-item) x)
                     (declare (ignore obj x))
                     (push :before events))
                   (defmethod dc-run :after ((obj dc-item) x)
                     (declare (ignore obj x))
                     (push :after events))
                   (defmethod dc-run :around ((obj dc-item) x)
                     (push :around-in events)
                     (let ((r (+ 100 (call-next-method))))
                       (push :around-out events)
                       r))
                   (let* ((obj (make-instance 'dc-item :n 5))
                          (val (dc-run obj 7)))
                     (list val (nreverse events))))",
                // SB-EXT UTF-8 octet conversions
                "(let ((octs (sb-ext:string-to-octets \"hello-rucl\" :external-format :utf-8)))
                   (list (length octs)
                         (aref octs 0)
                         (sb-ext:octets-to-string octs :external-format :utf-8)))",
                // SB-THREAD mutex + make-thread + join-thread
                "(let ((lk (sb-thread:make-mutex :name \"diff-lk\"))
                       (th (sb-thread:make-thread (lambda () (* 6 7)) :name \"diff-th\")))
                   (sb-thread:with-mutex (lk)
                     (list (sb-thread:thread-name th)
                           (sb-thread:join-thread th))))",
                // DECLAIM FTYPE, INLINE, PROCLAIM, DEFINE-COMPILER-MACRO
                "(progn
                   (declaim (ftype (function (fixnum fixnum) fixnum) dc-add))
                   (declaim (inline dc-add))
                   (defun dc-add (a b) (+ a b))
                   (define-compiler-macro dc-double (x) `(* 2 ,x))
                   (defun dc-double (x) (+ x x))
                   (proclaim '(optimize (speed 3)))
                   (defun dc-driver (n)
                     (+ (dc-add n 1) (dc-double n)))
                   (dc-driver 10))",
                // HANDLER-BIND + RESTART-CASE + INVOKE-RESTART
                "(handler-bind ((simple-error
                                 (lambda (c)
                                   (declare (ignore c))
                                   (invoke-restart 'use-value 99))))
                   (restart-case (error \"fail\")
                     (use-value (v) (+ v 1))))",
            ];

            for (idx, expr) in cases.iter().enumerate() {
                let sbcl_out = eval_sbcl(&format!("sbcl_compat_{idx}"), expr);
                let rucl_out = eval_rucl(expr);
                assert_eq!(
                    rucl_out, sbcl_out,
                    "SBCL compat differential mismatch on case #{idx}:\n{expr}"
                );
            }
        })
        .unwrap()
        .join()
        .unwrap();
}
