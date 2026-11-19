use rucl_vm::Vm;

#[test]
fn sb_c_rust_compiler_introspection_and_jit_tiers() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            r#"(progn
                 (defun add1 (x) (+ x 1))
                 (defun sum-loop (n)
                   (let ((acc 0))
                     (dotimes (i n acc)
                       (setf acc (+ acc i)))))
                 (add1 1)
                 (list (sb-c-rust:function-tier #'add1)
                       (sb-c-rust:jit-compiled-p #'add1)
                       (plusp (sb-c-rust:bytecode-length #'add1))
                       (consp (sb-c-rust:bytecode-op-names #'add1))
                       (sum-loop 10)
                       (sb-c-rust:function-tier #'sum-loop)
                       (sb-c-rust:jit-compiled-p #'sum-loop)
                       (getf (sb-c-rust:compiler-info #'sum-loop) :tier)
                       (getf (sb-c-rust:compiler-info #'sum-loop) :has-loop)))"#,
        )
        .unwrap();
    assert_eq!(vm.heap.prin1(res), "(1 NIL T T 45 2 T 2 T)");
}

#[test]
fn sb_c_rust_tail_call_and_constant_folding_inspection() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            r#"(progn
                 (defun folded () (+ 1 2 3))
                 (defun tail-rec (n acc)
                   (if (zerop n) acc (tail-rec (1- n) (+ acc n))))
                 (list (folded)
                       (tail-rec 100 0)
                       (<= (sb-c-rust:bytecode-length #'folded) 3)
                       (not (null (member "TailCallSelf"
                                          (sb-c-rust:bytecode-op-names #'tail-rec)
                                          :test (lambda (needle op)
                                                  (search needle op)))))))"#,
        )
        .unwrap();
    assert_eq!(vm.heap.prin1(res), "(6 5050 T T)");
}

#[test]
fn ansi_condition_slots_and_predicates_work() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            r#"(list
                 (handler-case (car 42)
                   (type-error (c)
                     (list (type-error-datum c)
                           (typep (type-error-datum c) (type-error-expected-type c)))))
                 (handler-case (nonexistent-fn-xyz)
                   (undefined-function (c)
                     (cell-error-name c)))
                 (keywordp :foo)
                 (keywordp 'foo)
                 (streamp *standard-output*)
                 (streamp t)
                 (cond (42)))"#,
        )
        .unwrap();
    assert_eq!(
        vm.heap.prin1(res),
        "((42 NIL) NONEXISTENT-FN-XYZ T NIL T NIL 42)"
    );
}

#[test]
fn ansi_pathname_and_package_helpers() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            r#"(list
                 (pathname-directory "/tmp/ansi-test/gclload1.lsp")
                 (pathname-name "/tmp/ansi-test/gclload1.lsp")
                 (pathname-type "/tmp/ansi-test/gclload1.lsp")
                 (make-pathname :directory '(:absolute "tmp" "ansi-test") :name "rt" :type "lsp")
                 (merge-pathnames "auxiliary/" "/tmp/ansi-test/"))"#,
        )
        .unwrap();
    assert_eq!(
        vm.heap.prin1(res),
        "((:ABSOLUTE \"tmp\" \"ansi-test\") \"gclload1\" \"lsp\" \"/tmp/ansi-test/rt.lsp\" \"/tmp/ansi-test/auxiliary/\")"
    );
}

#[test]
fn sbcl_pure_tests_adapted_for_rucl_and_sb_c_rust() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            r#"(progn
                 ;; Adapted from SBCL tests/case.pure.lisp, tests/character.pure.lisp, tests/coerce.pure.lisp
                 (defun checked-compile-rucl (form)
                   (let ((fn (compile nil form)))
                     (assert (functionp fn))
                     fn))
                 (let ((f1 (checked-compile-rucl '(lambda (x) (case x (t 'thing)))))
                       (f2 (checked-compile-rucl '(lambda (x) (ecase x (a 1) (b 2)))))
                       (f3 (checked-compile-rucl '(lambda (x) (coerce x 'list)))))
                   (list (funcall f1 'anything)
                         (funcall f2 'b)
                         (handler-case (funcall f2 'c)
                           (type-error (c) (type-error-datum c)))
                         (funcall f3 "abc")
                         (char-code (code-char 65))
                         (>= (sb-c-rust:function-tier f1) 1)
                         (>= (sb-c-rust:bytecode-length f2) 1))))"#,
        )
        .unwrap();
    assert_eq!(
        vm.heap.prin1(res),
        "(THING 2 C (#\\a #\\b #\\c) 65 T T)"
    );
}

#[test]
fn reader_shared_labels_and_array_literals() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            r#"(let ((shared '(#1=(a b) #1#))
                     (circ '#2=(x . #2#))
                     (mat #2A((1 2 3) (4 5 6))))
                 (list (eq (first shared) (second shared))
                       (car circ)
                       (cadr circ)
                       (eq circ (cdr circ))
                       (array-dimensions mat)
                       (aref mat 1 2)))"#,
        )
        .unwrap();
    assert_eq!(vm.heap.prin1(res), "(T X X T (2 3) 6)");
}

#[test]
fn sbcl_hash_table_string_and_cons_macro_compat() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            r#"(let ((ht (make-hash-table :test 'equal))
                     (xs '(b c)))
                 (setf (gethash "alpha" ht) 10)
                 (push 'a xs)
                 (let ((popped (pop xs)))
                   (list (gethash "alpha" ht)
                         (hash-table-test ht)
                         (string-trim '(#\Space #\Tab) "  hi  ")
                         (not (null (macro-function 'push)))
                         (not (null (macro-function 'pop)))
                         (not (null (macro-function 'pushnew)))
                         (not (null (macro-function 'remf)))
                         popped
                         xs)))"#,
        )
        .unwrap();
    assert_eq!(
        vm.heap.prin1(res),
        "(10 EQUAL \"hi\" T T T T A (B C))"
    );
}

#[test]
fn ansi_hash_table_iterator_and_rehash_params() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            r#"(let ((ht (make-hash-table :test 'eq))
                     (sum 0))
                 (setf (gethash 'a ht) 1)
                 (setf (gethash 'b ht) 2)
                 (setf (gethash 'c ht) 3)
                 (with-hash-table-iterator (next ht)
                   (loop
                     (multiple-value-bind (more k v) (next)
                       (unless more (return))
                       (setf sum (+ sum v)))))
                 (list sum
                       (> (hash-table-rehash-size ht) 1.0)
                       (and (> (hash-table-rehash-threshold ht) 0.0)
                            (<= (hash-table-rehash-threshold ht) 1.0))))"#,
        )
        .unwrap();
    assert_eq!(vm.heap.prin1(res), "(6 T T)");
}

#[test]
fn ansi_control_error_on_missing_throw_or_go_and_index_error_hierarchy() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            r#"(list
                 (handler-case (throw 'no-such-tag 1)
                   (control-error () :caught-throw))
                 (handler-case (go no-such-label)
                   (control-error () :caught-go))
                 (handler-case (char "ab" 99)
                   (error () :caught-index)))"#,
        )
        .unwrap();
    assert_eq!(
        vm.heap.prin1(res),
        "(:CAUGHT-THROW :CAUGHT-GO :CAUGHT-INDEX)"
    );
}
