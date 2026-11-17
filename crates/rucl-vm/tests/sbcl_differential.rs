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
    let wrapped = format!("(prin1 (progn {expr}))\n");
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
        // Defmacro + defstruct + higher-order functions
        "(progn
           (defstruct diff-pt x y)
           (defmacro with-diff ((v init) &body b) `(let ((,v ,init)) ,@b))
           (with-diff (p (make-diff-pt :x 7 :y 11))
             (list (diff-pt-p p) (+ (diff-pt-x p) (diff-pt-y p))
                   (reduce #'+ (mapcar (lambda (z) (* z z)) '(1 2 3 4))))))",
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
