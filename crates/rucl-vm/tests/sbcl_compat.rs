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
                 (namestring (make-pathname :directory '(:absolute "tmp" "ansi-test") :name "rt" :type "lsp"))
                 (namestring (merge-pathnames "auxiliary/" "/tmp/ansi-test/")))"#,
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

#[test]
fn sbcl_array_and_bit_ops_with_sb_c_rust() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            r#"(progn
                 ;; Adapted from SBCL tests/array.pure.lisp + SB-C-RUST compiler inspection
                 (let* ((a2 (make-array '(2 3) :initial-contents '((1 2 3) (4 5 6))))
                        (b1 #*1010)
                        (b2 #*1100)
                        (dest (make-array 4 :element-type 'bit :initial-element 0))
                        (bv0 (make-array nil :element-type 'bit :initial-element 1))
                        (adj (make-array 3 :adjustable t :initial-contents '(7 8 9))))
                   (defun bit-kernel (x y)
                     (bit-xor (bit-and x y) (bit-not x)))
                   (bit-ior b1 b2 dest)
                   (list (aref a2 1 2)
                         (array-in-bounds-p a2 1 2)
                         (array-in-bounds-p a2 2 0)
                         (equalp (bit-and b1 b2) #*1000)
                         (equalp dest #*1110)
                         (equalp (bit-eqv b1 b2) #*1001)
                         (equalp (bit-nand b1 b2) #*0111)
                         (equalp (bit-nor b1 b2) #*0001)
                         (equalp (bit-andc1 b1 b2) #*0100)
                         (equalp (bit-andc2 b1 b2) #*0010)
                         (equalp (bit-orc1 b1 b2) #*1101)
                         (equalp (bit-orc2 b1 b2) #*1011)
                         (aref (bit-not bv0))
                         (equalp (bit-kernel b1 b2) #*1101)
                         (typep #(1 2) 'simple-vector)
                         (typep adj 'simple-vector)
                         (typep "abc" 'simple-vector)
                         (typep #*10 'bit-vector)
                         (typep a2 'simple-array)
                         (>= (sb-c-rust:function-tier #'bit-kernel) 1)
                         (consp (sb-c-rust:bytecode-op-names #'bit-kernel))
                         (>= (getf (sb-c-rust:compiler-info #'bit-kernel) :tier) 1))))"#,
        )
        .unwrap();
    assert_eq!(
        vm.heap.prin1(res),
        "(6 T NIL T T T T T T T T T 0 T T NIL NIL T T T T T)"
    );
}

#[test]
fn sbcl_sequence_ops_with_sb_c_rust() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            r#"(progn
                 ;; Adapted from SBCL tests/seq.pure.lisp + SB-C-RUST inspection
                 (defun seq-kernel (xs ys)
                   (mismatch xs ys :from-end t :key #'abs))
                 (let ((v1 (vector 1 2 3 2 4))
                       (fp (make-array 5 :fill-pointer 0 :initial-element nil))
                       (s1 (copy-seq "abacad")))
                   (nsubstitute #\X #\a s1 :start 1 :count 2)
                   (fill v1 9 :start 1 :end 4)
                   (map-into fp #'+ '(1 2 3) '(10 20 30 40))
                   (list (substitute 99 2 '(1 2 3 2 4) :count 1 :from-end t)
                         (substitute-if 0 #'evenp '(1 2 3 4 5))
                         (substitute-if-not 0 #'oddp '(1 2 3 4 5))
                         s1
                         (equalp v1 #(1 9 9 9 4))
                         (mismatch '(1 2 3 4) '(1 2 9 4))
                         (seq-kernel '(1 -2 3) '(9 2 3))
                         (merge 'list '((1 a) (3 b)) '((2 c) (3 d)) #'< :key #'car)
                         (equalp fp #(11 22 33))
                         (fill-pointer fp)
                         (>= (sb-c-rust:function-tier #'seq-kernel) 1)
                         (>= (sb-c-rust:bytecode-length #'seq-kernel) 1))))"#,
        )
        .unwrap();
    assert_eq!(
        vm.heap.prin1(res),
        "((1 2 3 99 4) (1 0 3 0 5) (1 0 3 0 5) \"abXcXd\" T 2 1 ((1 A) (2 C) (3 B) (3 D)) T 3 T T)"
    );
}

#[test]
fn sbcl_float_and_math_tower_with_sb_c_rust() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            r#"(progn
                 ;; Adapted from SBCL tests/float.pure.lisp & tests/arith.pure.lisp
                 (defun ieee-round-check (x)
                   (multiple-value-bind (sig exp sgn) (decode-float x)
                     (list (float-radix x)
                           (float-digits x)
                           (float-precision x)
                           (float-sign -3.0d0 2.0d0)
                           (scale-float (* sig sgn) exp))))
                 (list (ieee-round-check 1.5d0)
                       (rational 0.5)
                       (rational -1.25d0)
                       (multiple-value-list (ffloor 5.5 2.0))
                       (multiple-value-list (fceiling -5.5 2.0))
                       (multiple-value-list (ftruncate -5.5 2.0))
                       (multiple-value-list (fround 5.0 2.0))
                       (signum -42)
                       (signum 3/4)
                       (= (phase -1.0d0) pi)
                       (< (abs (- (realpart (cis 0.0d0)) 1.0d0)) 1d-12)
                       (logeqv -1 0)
                       (lognand 6 3)
                       (lognor 6 3)
                       (logandc1 3 6)
                       (logandc2 6 3)
                       (logorc1 3 6)
                       (logorc2 6 3)
                       (logtest 6 2)
                       (logtest 4 2)
                       (mask-field (byte 4 4) #xFF)
                       (deposit-field #x30 (byte 4 4) #xFF)
                       (>= (sb-c-rust:function-tier #'ieee-round-check) 1)))"#,
        )
        .unwrap();
    assert_eq!(
        vm.heap.prin1(res),
        "((2 53 53 -2.0 1.5) 1/2 -5/4 (2.0 1.5) (-2.0 -1.5) (-2.0 -1.5) (2.0 1.0) -1 1 T T 0 -3 -8 4 4 -2 -2 T NIL 240 63 T)"
    );
}
