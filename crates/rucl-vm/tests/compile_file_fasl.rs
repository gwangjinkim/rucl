use rucl_vm::Vm;

#[test]
fn compile_file_writes_real_fasl_and_loads_in_fresh_vm() {
    let dir = std::env::temp_dir().join("rucl_fasl_test_1");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let lisp_path = dir.join("sample.lisp");
    let fasl_path = dir.join("sample.fasl");

    std::fs::write(
        &lisp_path,
        r#"
(defpackage :fasl-demo
  (:use :cl)
  (:export #:fib #:greet #:add-k #:*counter*))

(in-package :fasl-demo)

(defvar *counter* 10)

(defmacro with-bump ((var) &body body)
  `(let ((,var (1+ *counter*)))
     ,@body))

(defun fib (n)
  (if (< n 2) n (+ (fib (- n 1)) (fib (- n 2)))))

(defun greet (name &key (prefix "Hello"))
  (concatenate 'string prefix ", " name "!"))

(defun add-k (x)
  (with-bump (b) (+ x b)))

(eval-when (:compile-toplevel :load-toplevel :execute)
  (defun helper-ct (x) (* x 3)))
"#,
    )
    .unwrap();

    let mut vm1 = Vm::new();
    let lisp_str = lisp_path.to_string_lossy().replace('\\', "/");
    let res = vm1
        .eval_str(&format!(
            "(multiple-value-list (compile-file \"{lisp_str}\"))"
        ))
        .unwrap();
    let printed = vm1.heap.prin1(res);
    assert!(
        printed.contains("NIL NIL)"),
        "Expected (truename NIL NIL) from COMPILE-FILE, got {printed}"
    );
    assert!(fasl_path.exists(), "Expected .fasl file to be written");
    let bytes = std::fs::read(&fasl_path).unwrap();
    assert!(
        bytes.starts_with(b"RUCLFASL"),
        "Expected RUCLFASL magic header"
    );

    // Load the .fasl into a completely fresh VM (even after deleting the .lisp source!).
    std::fs::remove_file(&lisp_path).unwrap();
    let mut vm2 = Vm::new();
    let fasl_str = fasl_path.to_string_lossy().replace('\\', "/");
    vm2.eval_str(&format!("(load \"{fasl_str}\")")).unwrap();
    let out = vm2
        .eval_str(
            "(list (fasl-demo:fib 10)
                   (fasl-demo:greet \"World\" :prefix \"Hi\")
                   (fasl-demo:add-k 5)
                   (fasl-demo::helper-ct 7))",
        )
        .unwrap();
    assert_eq!(vm2.heap.prin1(out), "(55 \"Hi, World!\" 16 21)");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn compile_file_pathname_and_warnings_and_compilation_unit() {
    let dir = std::env::temp_dir().join("rucl_fasl_test_2");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let lisp_path = dir.join("warn.lisp");

    std::fs::write(
        &lisp_path,
        r#"
(defun uses-missing (x)
  (definitely-undefined-helper x))
"#,
    )
    .unwrap();

    let mut vm = Vm::new();
    let lisp_str = lisp_path.to_string_lossy().replace('\\', "/");
    let res = vm
        .eval_str(&format!(
            "(list (compile-file-pathname \"{lisp_str}\")
                   (with-compilation-unit ()
                     (multiple-value-list (compile-file \"{lisp_str}\"))))"
        ))
        .unwrap();
    let vals = vm.heap.list_to_vec(res).unwrap();
    let cfp = vm.heap.get_str(vals[0]).unwrap();
    assert!(
        cfp.ends_with("warn.fasl"),
        "Expected warn.fasl from COMPILE-FILE-PATHNAME, got {cfp}"
    );
    let cf_mvs = vm.heap.list_to_vec(vals[1]).unwrap();
    assert_eq!(cf_mvs.len(), 3);
    assert_eq!(cf_mvs[1], rucl_core::Value::T, "Expected warnings-p = T");
    assert_eq!(cf_mvs[2], rucl_core::Value::NIL, "Expected failure-p = NIL");
    let _ = std::fs::remove_dir_all(&dir);
}
