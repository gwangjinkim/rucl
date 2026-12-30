//! Paul Dietz `ansi-test` style compliance suite & Agentic Speculative Sandbox tests.
//! Run via `make test-ansi` or `make test`.

use rucl_vm::Vm;

/// Helper macro modeled on Paul Dietz's `ansi-test` `(deftest name form expected)`.
macro_rules! deftest_ansi {
    ($test_name:ident, $lisp_code:expr, $expected_prin1:expr) => {
        #[test]
        fn $test_name() {
            let mut vm = Vm::new();
            let val = vm.eval_str($lisp_code).unwrap_or_else(|e| {
                panic!("ANSI test `{}` failed with {e}", stringify!($test_name))
            });
            let actual = vm.heap.prin1(val);
            assert_eq!(
                actual,
                $expected_prin1,
                "ANSI compliance mismatch in `{}` for form:\n{}",
                stringify!($test_name),
                $lisp_code
            );
        }
    };
}

// ============================================================================
// Chapter 3 & 5: Special Operators, Evaluation, Lexical & Dynamic Scope
// ============================================================================

deftest_ansi!(
    ansi_quote_and_self_evaluating,
    "(list 'a 42 \"hi\" #\\x t nil '())",
    "(A 42 \"hi\" #\\x T NIL NIL)"
);

deftest_ansi!(
    ansi_let_parallel_vs_let_star_sequential,
    "(let ((x 10))
       (list
         (let ((x 20) (y x)) y)
         (let* ((x 20) (y x)) y)))",
    "(10 20)"
);

deftest_ansi!(
    ansi_lexical_closure_indefinite_extent_mutation,
    "(progn
       (defun make-counter (init)
         (let ((n init))
           (lambda (delta)
             (setq n (+ n delta))
             n)))
       (let ((c1 (make-counter 100))
             (c2 (make-counter 0)))
         (list (funcall c1 5)
               (funcall c1 10)
               (funcall c2 1)
               (funcall c1 0))))",
    "(105 115 1 115)"
);

deftest_ansi!(
    ansi_special_dynamic_binding_and_unwind,
    "(progn
       (defvar *dyn* 10)
       (defun read-dyn () *dyn*)
       (let ((before (read-dyn))
             (inside (let ((*dyn* 99)) (read-dyn)))
             (after (read-dyn)))
         (list before inside after)))",
    "(10 99 10)"
);

deftest_ansi!(
    ansi_flet_vs_labels_mutual_recursion,
    "(labels ((even-p (n) (if (= n 0) t (odd-p (- n 1))))
              (odd-p  (n) (if (= n 0) nil (even-p (- n 1)))))
       (list (even-p 10) (odd-p 10) (odd-p 7)))",
    "(T NIL T)"
);

deftest_ansi!(
    ansi_block_return_from_and_implicit_defun_block,
    "(progn
       (defun early-exit (x)
         (when (< x 0)
           (return-from early-exit :negative))
         (* x 2))
       (list (early-exit -5) (early-exit 21)))",
    "(:NEGATIVE 42)"
);

deftest_ansi!(
    ansi_tagbody_and_go_state_machine,
    "(let ((acc 0) (i 1))
       (tagbody
         top
         (when (> i 5) (go done))
         (setq acc (+ acc i))
         (setq i (1+ i))
         (go top)
         done)
       acc)",
    "15"
);

deftest_ansi!(
    ansi_catch_throw_and_unwind_protect_cleanup,
    "(let ((cleaned nil))
       (let ((res (catch 'ball
                    (unwind-protect
                        (progn
                          (throw 'ball :caught)
                          :unreachable)
                      (setq cleaned :cleaned-up)))))
         (list res cleaned)))",
    "(:CAUGHT :CLEANED-UP)"
);

deftest_ansi!(
    ansi_multiple_values_bind_and_call,
    "(list
       (multiple-value-bind (q r) (values 42 7)
         (+ q r))
       (multiple-value-call #'+ (values 1 2) (values 3 4)))",
    "(49 10)"
);

deftest_ansi!(
    ansi_progv_dynamic_binding,
    "(progv '(*dyn-a* *dyn-b*) '(30 12)
       (+ (eval '*dyn-a*) (eval '*dyn-b*)))",
    "42"
);

// ============================================================================
// Chapter 6, 14, 22: Macros, Backquote, Iteration (`dolist`, `dotimes`), `format`
// ============================================================================

deftest_ansi!(
    ansi_defmacro_backquote_and_splicing,
    "(progn
       (defmacro with-doubled ((var expr) &body body)
         `(let ((,var (* 2 ,expr)))
            ,@body))
       (with-doubled (x 21)
         (1+ x)))",
    "43"
);

deftest_ansi!(
    ansi_dolist_dotimes_and_higher_order_sequences,
    "(list
       (mapcar (lambda (x) (* x x)) '(1 2 3 4 5))
       (remove-if #'oddp '(1 2 3 4 5 6))
       (reduce #'+ '(10 20 30) :initial-value 5))",
    "((1 4 9 16 25) (2 4 6) 65)"
);

deftest_ansi!(
    ansi_format_directives,
    "(format nil \"Hello ~A, list=~S, num=~D!\" \"World\" '(a b) 42)",
    "\"Hello World, list=(A B), num=42!\""
);

// ============================================================================
// Chapter 9 & Agentic Extensions: Conditions, Restarts, Speculative World Forking
// ============================================================================

deftest_ansi!(
    ansi_handler_case_catches_division_by_zero,
    "(handler-case
       (/ 10 0)
       (division-by-zero (e) :recovered-from-div-zero))",
    ":RECOVERED-FROM-DIV-ZERO"
);

deftest_ansi!(
    sbcl_compat_reader_conditionals_and_sb_packages,
    "(progn
       (defun sample-fn (alpha beta) (+ alpha beta))
       (list
         #+sbcl :sbcl-active
         #-sbcl :sbcl-inactive
         (sb-introspect:function-lambda-list 'sample-fn)
         (sb-sys:sap-int (sb-sys:int-sap 4096))
         (sb-thread:join-thread (sb-thread:make-thread (lambda () (* 6 7))))))",
    "(:SBCL-ACTIVE (ALPHA BETA) 4096 42)"
);

#[test]
fn test_bytecode_compiler_and_vm_execution_fib_and_loops() {
    let mut vm = Vm::new();
    let res = vm
        .compile_and_run_bytecode(
            "(progn
               (defun fib-bc (n)
                 (if (<= n 1)
                     n
                     (+ (fib-bc (- n 1)) (fib-bc (- n 2)))))
               (let ((sum 0))
                 (dotimes (i 10 sum)
                   (setq sum (+ sum (fib-bc i))))))",
        )
        .unwrap();
    // Sum of fib(0)..fib(9): 0+1+1+2+3+5+8+13+21+34 = 88
    assert_eq!(vm.heap.prin1(res), "88");
}

// ============================================================================
// Chapter 6, 7, 8: LOOP Macro, DEFSTRUCT, and CLOS (1-Cycle Inline ClassId)
// ============================================================================

deftest_ansi!(
    ansi_loop_for_in_from_to_when_collect_and_sum,
    "(list
       (loop for x in '(1 2 3 4 5 6) when (evenp x) collect (* x 10))
       (loop for i from 1 to 10 sum i))",
    "((20 40 60) 55)"
);

deftest_ansi!(
    ansi_loop_collect_sentinel_into_and_improper_list,
    "(list
       (loop for x in nil collect x)
       (loop for i from 1 to 3 collect i append (list (* i 10)))
       (loop for i from 1 to 3 collect i into acc finally (return acc))
       (handler-case (loop for x in '(1 2 . 3) collect x)
         (type-error () :caught))
       (loop for x on '(1 2 . 3) collect (car x)))",
    "(NIL (1 10 2 20 3 30) (1 2 3) :CAUGHT (1 2))"
);

deftest_ansi!(
    ansi_nth_and_last_fast_path,
    "(list
       (nth 0 '(a b c))
       (nth 2 '(a b c))
       (nth 5 '(a b c))
       (nth 0 nil)
       (last '(a b c))
       (last nil)
       (last '(a . b))
       (last '(a b c) 2)
       (handler-case (nth -1 '(a b)) (type-error () :neg))
       (handler-case (nth 1 '(a . b)) (type-error () :dotted)))",
    "(A C NIL NIL (C) NIL (A . B) (B C) :NEG :DOTTED)"
);

deftest_ansi!(
    ansi_declare_optimize_safety_zero,
    "(progn
       (defun opt-sum-fast (n)
         (declare (optimize (speed 3) (safety 0)))
         (let ((acc 0))
           (dotimes (i n acc)
             (incf acc i))))
       (opt-sum-fast 100))",
    "4950"
);

deftest_ansi!(
    ansi_concat_constant_folding,
    "(list
       (concatenate 'string)
       (concatenate 'string \"a\")
       (concatenate 'string \"a\" \"b\" \"c\")
       (concatenate 'string \"a\" \"b\" (if t \"c\" \"d\")))",
    "(\"\" \"a\" \"abc\" \"abc\")"
);

deftest_ansi!(
    ansi_defstruct_constructor_predicate_and_accessors,
    "(progn
       (defstruct point x y)
       (let ((p (make-point :x 15 :y 27)))
         (list (point-p p) (point-p 42) (point-x p) (point-y p))))",
    "(T NIL 15 27)"
);

deftest_ansi!(
    ansi_clos_defclass_make_instance_and_polymorphic_defmethod,
    "(progn
       (defclass circle ()
         ((radius :initarg :radius :initform 1)))
       (defclass rect ()
         ((w :initarg :w) (h :initarg :h)))
       (defgeneric area (shape))
       (defmethod area ((s circle))
         (* 3 (slot-value s 'radius) (slot-value s 'radius)))
       (defmethod area ((s rect))
         (* (slot-value s 'w) (slot-value s 'h)))
       (let ((c (make-instance 'circle :radius 10))
             (r (make-instance 'rect :w 6 :h 7)))
         (list (area c) (area r))))",
    "(300 42)"
);

deftest_ansi!(
    polyglot_zero_copy_f64_blas_ddot_from_lisp,
    "(let ((v1 (make-f64-array 1.0 2.0 3.0 4.0))
           (v2 (make-f64-array 10.0 20.0 30.0 40.0)))
       (blas-ddot v1 v2))",
    "300.0"
);

// ============================================================================
// Chapter 5, 10, 11, 14, 16, 17, 18: SETF Places, Hash Tables, Packages,
// Destructuring-Bind, Case/Typecase, Strings, and Sequence Functions
// ============================================================================

deftest_ansi!(
    ansi_setf_places_incf_decf_push_and_pop,
    "(let ((pair (cons 10 20))
           (vec (vector 1 2 3))
           (stack nil)
           (n 5))
       (setf (car pair) 99)
       (setf (cdr pair) 88)
       (setf (aref vec 1) 42)
       (incf n 10)
       (decf n 3)
       (push :a stack)
       (push :b stack)
       (let ((popped (pop stack)))
         (list pair vec n popped stack)))",
    "((99 . 88) #(1 42 3) 12 :B (:A))"
);

deftest_ansi!(
    ansi_hash_tables_gethash_setf_remhash_and_maphash,
    "(let ((ht (make-hash-table :test 'equal)))
       (setf (gethash \"alpha\" ht) 100)
       (setf (gethash \"beta\" ht) 200)
       (let ((a (gethash \"alpha\" ht))
             (missing (gethash \"gamma\" ht :not-found))
             (cnt1 (hash-table-count ht)))
         (remhash \"beta\" ht)
         (list a missing cnt1 (hash-table-count ht))))",
    "(100 :NOT-FOUND 2 1)"
);

deftest_ansi!(
    ansi_case_ecase_typecase_and_destructuring_bind,
    "(list
       (case :b
         (:a 1)
         ((:b :c) 2)
         (otherwise 3))
       (typecase \"hello\"
         (integer :int)
         (string :str)
         (t :other))
       (destructuring-bind (a (b c) &rest r) '(10 (20 30) 40 50)
         (list a b c r)))",
    "(2 :STR (10 20 30 (40 50)))"
);

deftest_ansi!(
    ansi_sequences_member_assoc_find_position_count_every_some_sort,
    "(list
       (cdr (assoc :b '((:a . 1) (:b . 2) (:c . 3))))
       (find 30 '(10 20 30 40))
       (position 30 '(10 20 30 40))
       (count 2 '(1 2 3 2 4 2))
       (every #'evenp '(2 4 6 8))
       (some #'oddp '(2 4 5 8))
       (sort (list 40 10 30 20) #'<))",
    "(2 30 2 3 T T (10 20 30 40))"
);

deftest_ansi!(
    ansi_strings_and_characters_operations,
    "(list
       (string-upcase \"Hello Lisp!\")
       (string-downcase \"RUCL\")
       (char \"ABC\" 1)
       (string= \"foo\" \"foo\")
       (subseq \"abcdef\" 1 4)
       (concatenate 'string \"ru\" \"cl\" \"-2026\"))",
    "(\"HELLO LISP!\" \"rucl\" #\\B T \"bcd\" \"rucl-2026\")"
);

deftest_ansi!(
    ansi_defpackage_and_in_package_namespace_isolation,
    "(progn
       (defpackage :math-utils
         (:use :cl)
         (:export #:triple))
       (in-package :math-utils)
       (defun triple (x) (* x 3))
       (in-package :cl-user)
       (math-utils:triple 14))",
    "42"
);

#[test]
fn test_agentic_structured_json_condition_and_restarts() {
    let mut vm = Vm::new();
    let err = vm
        .eval_sandboxed(
            "(restart-case (undefined-fn 42) (define-now () :ok))",
            10_000,
            false,
        )
        .unwrap_err();

    assert_eq!(err.condition_type, "UNDEFINED-FUNCTION");
    let json = err.to_json();
    assert!(json.contains(r#""status":"CONDITION_SIGNALED""#));
    assert!(json.contains(r#""condition_type":"UNDEFINED-FUNCTION""#));
    assert!(json.contains(r#""id":"DEFINE-NOW""#));
}

#[test]
fn test_agentic_fuel_limit_stops_infinite_loop_and_rolls_back_state() {
    let mut vm = Vm::new();
    vm.eval_str("(defvar *counter* 100)").unwrap();

    // Agent runs an untrusted form that mutates `*counter*` and enters an infinite loop!
    let res = vm.eval_sandboxed(
        "(progn (setq *counter* 9999) (tagbody loop (go loop)))",
        500, // max 500 VM steps
        true,
    );

    let err = res.unwrap_err();
    assert_eq!(err.condition_type, "RESOURCE-LIMIT-EXCEEDED");

    // Verify `*counter*` was automatically rolled back to `100`!
    let val = vm.eval_str("*counter*").unwrap();
    assert_eq!(vm.heap.prin1(val), "100");
}

// ============================================================================
// Chapter 12: Full ANSI Numerical Tower (Ratios, Bignums, Complex, Bitwise)
// ============================================================================

deftest_ansi!(
    ansi_numerical_tower_ratios_and_canonical_reduction,
    "(list
       1/3
       2/4
       -6/3
       (/ 1 3)
       (/ 6 3)
       (+ 1/3 1/6)
       (+ 1/3 2/3)
       (* 2/3 3/4)
       (/ 1/2 1/4)
       (numerator 3/4)
       (denominator 3/4)
       (rationalp 3/4)
       (< 1/3 1/2))",
    "(1/3 1/2 -2 1/3 2 1/2 1 1/2 2 3 4 T T)"
);

deftest_ansi!(
    ansi_numerical_tower_complex_numbers,
    "(list
       #C(3 4)
       #C(7 0)
       (complex 5 0)
       (+ #C(1 2) #C(3 4))
       (- #C(5 6) #C(2 1))
       (* #C(1 2) #C(3 4))
       (realpart #C(3 4))
       (imagpart #C(3 4))
       (conjugate #C(3 4))
       (complexp #C(3 4))
       (complexp #C(7 0)))",
    "(#C(3 4) 7 5 #C(4 6) #C(3 5) #C(-5 10) 3 4 #C(3 -4) T NIL)"
);

deftest_ansi!(
    ansi_numerical_tower_bignums_and_expt,
    "(list
       (expt 2 100)
       (integerp (expt 2 100))
       (> (expt 2 100) (expt 2 60))
       (/ (expt 2 100) (expt 2 90)))",
    "(1267650600228229401496703205376 T T 1024)"
);

deftest_ansi!(
    ansi_numerical_tower_bitwise_and_rounding_multiple_values,
    "(list
       (logand 12 10)
       (logior 12 10)
       (logxor 12 10)
       (ash 1 10)
       (ash 1024 -3)
       (abs -42)
       (min 5 2 9 -3 4)
       (max 5 2 9 -3 4)
       (gcd 48 18)
       (lcm 12 18)
       (multiple-value-bind (q r) (floor 17 5) (list q r))
       (multiple-value-bind (q r) (floor -17 5) (list q r))
       (multiple-value-bind (q r) (truncate -17 5) (list q r))
       (multiple-value-bind (q r) (ceiling 17 5) (list q r)))",
    "(8 14 6 1024 128 42 -3 9 6 36 (3 2) (-4 3) (-3 -2) (4 -3))"
);

// ============================================================================
// Chapter 7: Full CLOS — Inheritance, Accessors, :before/:after/:around,
// and call-next-method / next-method-p
// ============================================================================

deftest_ansi!(
    ansi_clos_inheritance_slot_merging_and_accessors,
    "(progn
       (defclass shape ()
         ((color :initarg :color :initform :black :accessor shape-color)))
       (defclass colored-circle (shape)
         ((radius :initarg :radius :initform 5 :accessor circle-radius)))
       (let ((c (make-instance 'colored-circle :color :blue :radius 10)))
         (let ((initial-color (shape-color c))
               (r (circle-radius c)))
           (setf (shape-color c) :crimson)
           (list initial-color
                 (shape-color c)
                 r
                 (typep c 'colored-circle)
                 (typep c 'shape)
                 (slot-boundp c 'radius)))))",
    "(:BLUE :CRIMSON 10 T T T)"
);

deftest_ansi!(
    ansi_clos_method_combination_before_after_around_and_call_next_method,
    "(let ((trace nil))
       (defclass animal () ())
       (defclass dog (animal) ())
       (defgeneric greet (x))
       (defmethod greet ((x animal))
         (push :primary-animal trace)
         :animal)
       (defmethod greet ((x dog))
         (push (list :primary-dog (next-method-p)) trace)
         (call-next-method)
         :dog)
       (defmethod greet :before ((x animal))
         (push :before-animal trace))
       (defmethod greet :before ((x dog))
         (push :before-dog trace))
       (defmethod greet :after ((x animal))
         (push :after-animal trace))
       (defmethod greet :after ((x dog))
         (push :after-dog trace))
       (defmethod greet :around ((x dog))
         (push :around-enter trace)
         (let ((res (call-next-method)))
           (push :around-exit trace)
           res))
       (let ((result (greet (make-instance 'dog))))
         (list result (reverse trace))))",
    "(:DOG (:AROUND-ENTER :BEFORE-DOG :BEFORE-ANIMAL (:PRIMARY-DOG T) :PRIMARY-ANIMAL :AFTER-ANIMAL :AFTER-DOG :AROUND-EXIT))"
);

// ============================================================================
// Chapter 14, 17, 21, 22: Rich FORMAT (~{...~^...~}, ~[...~], ~X/~B),
// Extended LOOP (across, always, never, thereis, count, maximize),
// String Streams (with-output-to-string, read-from-string), and Sequences/Sets
// ============================================================================

deftest_ansi!(
    ansi_format_iteration_conditionals_and_radices,
    "(list
       (format nil \"[~{~A~^, ~}]\" '(10 20 30))
       (format nil \"~:[no~;yes~] ~:[no~;yes~]\" nil t)
       (format nil \"hex=~X bin=~B\" 255 10))",
    "(\"[10, 20, 30]\" \"no yes\" \"hex=FF bin=1010\")"
);

deftest_ansi!(
    ansi_loop_across_vector_always_never_thereis_count_maximize,
    "(list
       (loop for x across #(10 20 30) collect (+ x 1))
       (loop for x in '(2 4 6 8) always (evenp x))
       (loop for x in '(2 4 5 8) always (evenp x))
       (loop for x in '(1 3 5) never (evenp x))
       (loop for x in '(1 3 8 9) thereis (and (evenp x) (* x 10)))
       (loop for x in '(1 2 3 4 5 6) count (oddp x))
       (loop for x in '(10 50 30 20) maximize x))",
    "((11 21 31) T NIL T 80 3 50)"
);

deftest_ansi!(
    ansi_string_streams_and_read_from_string,
    "(list
       (with-output-to-string (s)
         (princ \"value=\" s)
         (prin1 '(a b) s))
       (read-from-string \"(defun add (x y) (+ x y))\")
       (prin1-to-string '(1 \"two\" :three))
       (princ-to-string \"plain\"))",
    "(\"value=(A B)\" (DEFUN ADD (X Y) (+ X Y)) \"(1 \\\"two\\\" :THREE)\" \"plain\")"
);

deftest_ansi!(
    ansi_higher_order_sequences_sets_and_coerce,
    "(list
       (remove-if-not #'evenp '(1 2 3 4 5 6))
       (find-if #'evenp '(1 3 4 7 8))
       (position-if #'evenp '(1 3 4 7 8))
       (count-if #'evenp '(1 2 3 4 5 6))
       (mapcan (lambda (x) (list x (* x 10))) '(1 2 3))
       (coerce #(a b c) 'list)
       (coerce '(10 20) 'vector)
       (multiple-value-list (floor 17 5)))",
    "((2 4 6) 4 2 3 (1 10 2 20 3 30) (A B C) #(10 20) (3 2))"
);

// ============================================================================
// Chapter 20, 21, 24: File I/O (with-open-file, probe-file) and System Construction (load)
// ============================================================================

#[test]
fn ansi_file_io_with_open_file_probe_file_and_load() {
    let mut vm = Vm::new();
    let tmp_path = std::env::temp_dir().join("rucl_test_module.lisp");
    let path_str = tmp_path.to_str().unwrap().replace('\\', "/");

    let code = format!(
        r#"(progn
             (with-open-file (out "{path_str}" :direction :output)
               (princ "(defun loaded-cube (n) (* n n n))" out))
             (let ((exists (if (probe-file "{path_str}") t nil))
                   (loaded (load "{path_str}")))
               (list exists loaded (loaded-cube 4))))"#
    );

    let val = vm.eval_str(&code).unwrap();
    let _ = std::fs::remove_file(&tmp_path);
    assert_eq!(vm.heap.prin1(val), "(T T 64)");
}

#[test]
fn ansi_compile_file_forces_compile_mode_and_restores_evaluator_mode() {
    let mut vm = Vm::new();
    let tmp_path = std::env::temp_dir().join("rucl_test_compile_file_mode.lisp");
    let path_str = tmp_path.to_str().unwrap().replace('\\', "/");

    let code = format!(
        r#"(progn
             (with-open-file (out "{path_str}" :direction :output)
               (princ "(defun cf-square (n) (* n n))" out))
             (setf sb-ext:*evaluator-mode* :interpret)
             (let* ((out-path (compile-file "{path_str}"))
                    (defined-before-load (if (fboundp 'cf-square) t nil))
                    (_ (load out-path))
                    (tier-after (sb-ext:function-tier #'cf-square))
                    (comp-after (compiled-function-p #'cf-square))
                    (mode-after sb-ext:*evaluator-mode*)
                    (res (cf-square 9)))
               (list (pathnamep out-path) defined-before-load tier-after comp-after mode-after res)))"#
    );

    let val = vm.eval_str(&code).unwrap();
    let _ = std::fs::remove_file(&tmp_path);
    assert_eq!(vm.heap.prin1(val), "(T NIL 1 T :INTERPRET 81)");
}

// ============================================================================
// Phases 10–13: CL:COMPILE, CL:DISASSEMBLE, DO/DO*, ROTATEF/SHIFTF,
// DEFINE-CONDITION, MAKE-ARRAY, SET-MACRO-CHARACTER, and Auto-Tiering JIT
// ============================================================================

deftest_ansi!(
    ansi_compile_disassemble_and_compiled_function_p,
    "(progn
       (defun fib-comp (n)
         (if (<= n 1)
             n
             (+ (fib-comp (- n 1)) (fib-comp (- n 2)))))
       (defun ratio-comp (a b) (+ a b))
       (let ((before (compiled-function-p #'fib-comp))
             (c1 (compile 'fib-comp))
             (c2 (compile 'ratio-comp))
             (after (compiled-function-p #'fib-comp))
             (asm (with-output-to-string (*standard-output*) (disassemble 'fib-comp))))
         (list before c1 c2 after (fib-comp 10) (ratio-comp 1/3 1/6) (> (length asm) 10))))",
    "(NIL FIB-COMP RATIO-COMP T 55 1/2 T)"
);

deftest_ansi!(
    ansi_do_do_star_rotatef_shiftf_prog2_psetq_symbol_macrolet,
    "(list
       (do ((i 0 (1+ i))
            (acc 0 (+ acc i)))
           ((> i 5) acc))
       (do* ((x 1 (1+ x))
             (y (* x 2) (* x 2)))
            ((= x 4) y))
       (let ((a 10) (b 20) (c 30))
         (rotatef a b c)
         (list a b c))
       (let ((a 10) (b 20))
         (list (shiftf a b 99) a b))
       (let ((x 1) (y 2))
         (psetq x y y x)
         (list x y))
       (prog2 10 20 30)
       (symbol-macrolet ((magic 42))
         (+ magic 8)))",
    "(15 8 (20 30 10) (10 20 99) (2 1) 20 50)"
);

deftest_ansi!(
    ansi_define_condition_ignore_errors_and_make_array,
    "(progn
       (define-condition http-error (error)
         ((status :initarg :status :reader http-status)))
       (let ((caught (handler-case
                         (error 'http-error :status 404)
                       (http-error (c) (http-status c))))
             (ignored (ignore-errors (/ 1 0)))
             (arr (make-array 4 :initial-element 7)))
         (setf (aref arr 2) 99)
         (list caught ignored (length arr) (aref arr 0) (aref arr 2))))",
    "(404 NIL 4 7 99)"
);

deftest_ansi!(
    ansi_programmable_readtable_set_macro_character,
    "(progn
       (set-macro-character #\\$
         (lambda (stream ch)
           (list 'cents (read-from-string stream))))
       (defun cents (x) (* x 100))
       (eval (read-from-string \"(+ $5 $2)\")))",
    "700"
);

deftest_ansi!(
    ansi_auto_tiering_hot_function_promotion,
    "(progn
       (defun hot-step (x) (+ x 1))
       (let ((tier-before (sb-ext:function-tier #'hot-step))
             (acc 0))
         (dotimes (i 60)
           (setq acc (hot-step acc)))
         (list tier-before (sb-ext:function-tier #'hot-step) (compiled-function-p #'hot-step) acc)))",
    "(0 1 T 60)"
);

// ============================================================================
// Phase 14: Complete 978 ANSI X3.226-1994 COMMON-LISP Symbol Coverage
// ============================================================================

#[test]
fn ansi_all_978_common_lisp_symbols_exported_and_bound() {
    use rucl_vm::ansi_symbols::ANSI_CL_978_SYMBOLS;
    use std::collections::HashSet;

    assert_eq!(ANSI_CL_978_SYMBOLS.len(), 978);
    let unique: HashSet<&str> = ANSI_CL_978_SYMBOLS.iter().copied().collect();
    assert_eq!(unique.len(), 978, "All 978 ANSI CL symbols must be unique");

    let mut vm = Vm::new();
    let cl_pkg = vm.heap.symbols.cl_pkg;
    let mut missing_syms = Vec::new();
    let mut bogus_fboundp = Vec::new();
    for &sym_name in &ANSI_CL_978_SYMBOLS {
        let sym_id = vm.heap.symbols.intern_in(cl_pkg, sym_name);
        let entry = vm.heap.symbols.get(sym_id);
        assert_eq!(
            entry.package, cl_pkg,
            "Symbol {sym_name} must belong to COMMON-LISP"
        );
        let ansi_unbound = sym_name.starts_with('&')
            || matches!(
                sym_name,
                "SINGLE-FLOAT" | "DOUBLE-FLOAT" | "SHORT-FLOAT" | "LONG-FLOAT"
            );
        if ansi_unbound {
            if vm.heap.symbols.val(sym_id) != rucl_core::Value::UNBOUND
                || entry.function != rucl_core::Value::UNBOUND
            {
                bogus_fboundp.push(sym_name);
            }
        } else {
            let is_pure_non_operator_cl_symbol = matches!(
                sym_name,
                "ARRAY"
                    | "BASE-CHAR"
                    | "BASE-STRING"
                    | "BIGNUM"
                    | "BIT-VECTOR"
                    | "BOOLEAN"
                    | "BROADCAST-STREAM"
                    | "BUILT-IN-CLASS"
                    | "CALL-METHOD"
                    | "CLASS"
                    | "COMPILATION-SPEED"
                    | "COMPILED-FUNCTION"
                    | "COMPILER-MACRO"
                    | "CONCATENATED-STREAM"
                    | "CONDITION"
                    | "CONTROL-ERROR"
                    | "DEBUG"
                    | "DECLARATION"
                    | "DECLARE"
                    | "DYNAMIC-EXTENT"
                    | "ECHO-STREAM"
                    | "END-OF-FILE"
                    | "EXTENDED-CHAR"
                    | "FILE-ERROR"
                    | "FILE-STREAM"
                    | "FIXNUM"
                    | "FLOATING-POINT-INEXACT"
                    | "FLOATING-POINT-INVALID-OPERATION"
                    | "FLOATING-POINT-OVERFLOW"
                    | "FLOATING-POINT-UNDERFLOW"
                    | "FTYPE"
                    | "GENERIC-FUNCTION"
                    | "HASH-TABLE"
                    | "IGNORABLE"
                    | "IGNORE"
                    | "INLINE"
                    | "INTEGER"
                    | "KEYWORD"
                    | "MAKE-METHOD"
                    | "METHOD"
                    | "METHOD-COMBINATION"
                    | "NOTINLINE"
                    | "NUMBER"
                    | "OPTIMIZE"
                    | "OTHERWISE"
                    | "PACKAGE-ERROR"
                    | "PARSE-ERROR"
                    | "PPRINT-EXIT-IF-LIST-EXHAUSTED"
                    | "PPRINT-POP"
                    | "PRINT-NOT-READABLE"
                    | "PROGRAM-ERROR"
                    | "RANDOM-STATE"
                    | "RATIO"
                    | "READER-ERROR"
                    | "READTABLE"
                    | "REAL"
                    | "RESTART"
                    | "SAFETY"
                    | "SATISFIES"
                    | "SEQUENCE"
                    | "SERIOUS-CONDITION"
                    | "SIGNED-BYTE"
                    | "SIMPLE-ARRAY"
                    | "SIMPLE-BASE-STRING"
                    | "SIMPLE-BIT-VECTOR"
                    | "SIMPLE-CONDITION"
                    | "SIMPLE-ERROR"
                    | "SIMPLE-STRING"
                    | "SIMPLE-TYPE-ERROR"
                    | "SIMPLE-VECTOR"
                    | "SIMPLE-WARNING"
                    | "SPACE"
                    | "SPECIAL"
                    | "SPEED"
                    | "STANDARD"
                    | "STANDARD-CHAR"
                    | "STANDARD-CLASS"
                    | "STANDARD-GENERIC-FUNCTION"
                    | "STANDARD-METHOD"
                    | "STANDARD-OBJECT"
                    | "STORAGE-CONDITION"
                    | "STREAM"
                    | "STREAM-ERROR"
                    | "STRING-STREAM"
                    | "STRUCTURE"
                    | "STRUCTURE-CLASS"
                    | "STRUCTURE-OBJECT"
                    | "STYLE-WARNING"
                    | "SYNONYM-STREAM"
                    | "TWO-WAY-STREAM"
                    | "TYPE"
                    | "TYPE-ERROR"
                    | "UNBOUND-SLOT"
                    | "UNBOUND-VARIABLE"
                    | "UNDEFINED-FUNCTION"
                    | "UNSIGNED-BYTE"
                    | "VARIABLE"
                    | "WARNING"
            );
            if is_pure_non_operator_cl_symbol {
                if entry.function != rucl_core::Value::UNBOUND {
                    bogus_fboundp.push(sym_name);
                }
            } else if entry.function == rucl_core::Value::UNBOUND
                && vm.heap.symbols.val(sym_id) == rucl_core::Value::UNBOUND
                && !vm.is_builtin_cl_macro(sym_id)
                && !rucl_vm::ansi_symbols::is_ansi_special_operator_name(sym_name)
                && !vm.class_by_name.contains_key(&sym_id)
                && !vm.deftypes.contains_key(&sym_id)
            {
                missing_syms.push(sym_name);
            }
        }
    }
    assert!(
        bogus_fboundp.is_empty(),
        "ANSI CL non-operator symbols must NOT be falsely fboundp: {bogus_fboundp:?}"
    );
    assert!(
        missing_syms.is_empty(),
        "ANSI CL operator/variable/type symbols missing binding: {missing_syms:?}"
    );
}

deftest_ansi!(
    ansi_plist_symbols_prog_with_slots_streams_and_math,
    "(progn
       (defclass Box () ((val :initarg :val :accessor box-val)))
       (list
         (symbol-name 'hello)
         (boundp 'pi)
         (fboundp 'car)
         (progn (setf (get 'item :color) :blue) (get 'item :color))
         (getf '(:a 10 :b 20 :c 30) :b)
         (let ((xs '(2 3))) (pushnew 2 xs) (pushnew 1 xs) xs)
         (prog ((i 0))
           top
           (incf i)
           (when (= i 5) (return (* i 10)))
           (go top))
         (let ((b (make-instance 'Box :val 77)))
           (with-slots (val) b
             (+ val 3)))
         (with-input-from-string (s \"line1\nline2\")
           (read-line s))
         (parse-integer \"42\")
         (round 3.6)
         (equalp \"Hello\" \"hello\")
         (elt '(10 20 30) 1)
         (acons :k 99 '((:a . 1)))
         (pairlis '(a b) '(1 2))
         (sublis '((x . 10) (y . 20)) '(+ x y))
         (make-list 3 :initial-element :ok)
         (notany #'evenp '(1 3 5))
         (notevery #'evenp '(2 4 5))
         (let (q r)
           (multiple-value-setq (q r) (floor 17 5))
           (list q r))))",
    "(\"HELLO\" T T :BLUE 20 (1 2 3) 50 80 \"line1\" 42 4 T 20 ((:K . 99) (:A . 1)) ((A . 1) (B . 2)) (+ 10 20) (:OK :OK :OK) T T (3 2))"
);

deftest_ansi!(
    ansi_cxr_sets_trees_byte_specifiers_and_boole,
    "(list
       (caar '((10 20) 30))
       (cadddr '(1 2 3 4 5))
       (fifth '(a b c d e f))
       (nthcdr 2 '(10 20 30 40))
       (butlast '(1 2 3 4))
       (tree-equal '(1 (2 3)) (copy-tree '(1 (2 3))))
       (subst :new :old '(a (:old b) :old))
       (union '(1 2) '(2 3))
       (intersection '(1 2 3) '(2 3 4))
       (set-difference '(1 2 3 4) '(2 4))
       (subsetp '(1 2) '(1 2 3))
       (let ((b (byte 4 4)))
         (list (byte-size b) (byte-position b) (ldb b #xAB) (dpb #xF b #x02)))
       (boole boole-and #b1100 #b1010)
       (boole boole-ior #b1100 #b1010)
       (boole boole-xor #b1100 #b1010)
       (logbitp 3 #b1000)
       (logcount #b101101)
       (integer-length 255)
       (isqrt 81))",
    "(10 4 E (30 40) (1 2 3) T (A (:NEW B) :NEW) (1 2 3) (2 3) (1 3) T (4 4 10 242) 8 14 6 T 4 8 9)"
);

deftest_ansi!(
    ansi_chars_strings_sequences_hashtables_clos_and_pathnames,
    "(list
       (alpha-char-p #\\A)
       (digit-char-p #\\7)
       (char-upcase #\\a)
       (char-code #\\A)
       (code-char 66)
       (char-equal #\\a #\\A)
       (string-trim \" \" \"  hello  \")
       (string-capitalize \"hello world\")
       (make-string 3 :initial-element #\\x)
       (substitute 99 2 '(1 2 3 2 4))
       (remove-duplicates '(1 2 1 3 2 4))
       (search '(2 3) '(1 2 3 4))
       (funcall (complement #'evenp) 3)
       (funcall (constantly 42) 1 2 3)
       (nth-value 1 (floor 17 5))
       (values-list '(100 200))
       (let ((ht (make-hash-table))
             (sum 0))
         (setf (gethash :a ht) 10)
         (setf (gethash :b ht) 20)
         (maphash (lambda (k v) (declare (ignore k)) (incf sum v)) ht)
         (clrhash ht)
         (list sum (hash-table-count ht)))
       (file-namestring \"/usr/local/bin/rucl\")
       (directory-namestring \"/usr/local/bin/rucl\"))",
    "(T 7 #\\A 65 #\\B T \"hello\" \"Hello World\" \"xxx\" (1 99 3 99 4) (1 3 2 4) 1 T 42 2 100 (30 0) \"rucl\" \"/usr/local/bin/\")"
);

deftest_ansi!(
    ansi_ecosystem_packages_alexandria_bordeaux_threads_edicl,
    "(progn
       (defpackage :alexandria (:nicknames :alex) (:use :cl) (:export #:flatten #:iota))
       (in-package :alexandria)
       (defun flatten (tree)
         (let ((list nil))
           (labels ((traverse (subtree)
                      (when subtree
                        (if (consp subtree)
                            (progn
                              (traverse (car subtree))
                              (traverse (cdr subtree)))
                            (push subtree list)))))
             (traverse tree))
           (nreverse list)))
       (defun iota (n &key (start 0) (step 1))
         (loop for i from 0 below n collect (+ start (* i step))))
       (in-package :cl-user)
       (let ((lock (sb-thread:make-mutex :name \"bt-lock\"))
             (sem (sb-thread:make-semaphore :name \"bt-sem\" :count 1))
             (acc 0))
         (sb-thread:with-mutex (lock)
           (incf acc 10))
         (sb-thread:signal-semaphore sem 2)
         (let ((th (sb-thread:make-thread (lambda () (sb-thread:with-mutex (lock) (+ acc 32))) :name \"worker\")))
           (list
             (alex:flatten '(1 (2 (3 4)) 5))
             (alexandria:iota 4 :start 10 :step 5)
             (sb-thread:thread-name th)
             (sb-thread:join-thread th)
             (sb-thread:wait-on-semaphore sem)
             (> (get-internal-real-time) 0)))))",
    "((1 2 3 4 5) (10 15 20 25) \"worker\" 42 2 T)"
);

deftest_ansi!(
    ansi_sb_ext_evaluator_mode_interpret_compile_auto,
    "(progn
       (let ((default-mode sb-ext:*evaluator-mode*))
         (setf sb-ext:*evaluator-mode* :interpret)
         (defun interp-add (x) (+ x 1))
         (let ((acc 0)
               (tier-init (sb-ext:function-tier #'interp-add))
               (comp-init (compiled-function-p #'interp-add)))
           (dotimes (i 20)
             (setq acc (interp-add acc)))
           (let ((tier-after-calls (sb-ext:function-tier #'interp-add))
                 (comp-after-calls (compiled-function-p #'interp-add)))
             (compile 'interp-add)
             (let ((tier-manual (sb-ext:function-tier #'interp-add))
                   (comp-manual (compiled-function-p #'interp-add))
                   (manual-res (interp-add 41)))
               (setf sb-ext:*evaluator-mode* :compile)
               (defun comp-mul (x y) (* x y))
               (let* ((lam (lambda (x) (+ x 5)))
                      (comp-tier (sb-ext:function-tier #'comp-mul))
                      (comp-p (compiled-function-p #'comp-mul))
                      (lam-tier (sb-ext:function-tier lam))
                      (lam-p (compiled-function-p lam))
                      (top-sum (eval '(let ((s 0)) (dotimes (i 10) (setq s (+ s i))) s))))
                 (let ((dyn-tier
                         (let ((sb-ext:*evaluator-mode* :interpret))
                           (defun dyn-interp (x) (+ x 2))
                           (dyn-interp 1)
                           (sb-ext:function-tier #'dyn-interp))))
                   (defun dyn-comp (x) (+ x 3))
                   (let* ((restored-mode sb-ext:*evaluator-mode*)
                          (dyn-after-tier (sb-ext:function-tier #'dyn-comp))
                          (anon-compiled (compile nil '(lambda (x) (+ x 10)))))
                     (setf sb-ext:*evaluator-mode* :auto)
                     (list default-mode
                           tier-init comp-init
                           tier-after-calls comp-after-calls acc
                           tier-manual comp-manual manual-res
                           comp-tier comp-p lam-tier lam-p top-sum
                           dyn-tier restored-mode dyn-after-tier
                           (compiled-function-p anon-compiled)
                           (funcall anon-compiled 5))))))))))",
    "(:AUTO 0 NIL 0 NIL 20 1 T 42 1 T 1 T 45 0 :COMPILE 1 T 15)"
);

deftest_ansi!(
    ansi_sb_ext_evaluator_mode_resume_auto_and_fallback,
    "(progn
       (setf sb-ext:*evaluator-mode* :interpret)
       (defun resume-fn (x) (+ x 10))
       (dotimes (i 5) (resume-fn i))
       (let ((tier-in-interp (sb-ext:function-tier #'resume-fn)))
         (setf sb-ext:*evaluator-mode* :auto)
         (let ((res (resume-fn 7))
               (tier-in-auto (sb-ext:function-tier #'resume-fn)))
           (setf sb-ext:*evaluator-mode* :compile)
           (defun opt-fallback (x &optional (y 1)) (+ x y))
           (let* ((k 100)
                  (cap-fn (lambda (x) (+ x k))))
             (setf sb-ext:*evaluator-mode* :auto)
             (list tier-in-interp res tier-in-auto
                   (opt-fallback 5) (opt-fallback 5 6)
                   (funcall cap-fn 23))))))",
    "(0 17 1 6 11 123)"
);

deftest_ansi!(
    ansi_lambda_list_key_renaming_supplied_p_and_allow_other_keys,
    "(progn
       (defvar *kw-dyn-fmt* 'single-float)
       (defun kw-full (a &key ((:ext-x x) 10 x-p)
                            (y (+ x 1) y-p)
                            ((:format *kw-dyn-fmt*) *kw-dyn-fmt*)
                            ((non-kw-sym z) 99 z-p))
         (list a x x-p y y-p *kw-dyn-fmt* z z-p))
       (defun kw-allow (&key (a 1) &allow-other-keys) a)
       (defun kw-strict (&key (a 1)) a)
       (let ((res-default (kw-full 1))
             (res-explicit (kw-full 2 :ext-x 5 :format 'double-float 'non-kw-sym 7))
             (res-after-dyn *kw-dyn-fmt*)
             (res-dup (kw-full 3 :ext-x 20 :ext-x 999))
             (res-allow (kw-allow :a 42 :extra 100))
             (res-allow-arg (kw-strict :a 43 :allow-other-keys t :extra 100))
             (res-err (handler-case (progn (kw-strict :bogus 1) :no-error)
                        (error () :caught))))
         (list res-default res-explicit res-after-dyn res-dup res-allow res-allow-arg res-err)))",
    "((1 10 NIL 11 NIL SINGLE-FLOAT 99 NIL) (2 5 T 6 NIL DOUBLE-FLOAT 7 T) SINGLE-FLOAT (3 20 T 21 NIL SINGLE-FLOAT 99 NIL) 42 43 :CAUGHT)"
);

deftest_ansi!(
    ansi_lambda_list_optional_and_aux_compile_and_interpret,
    "(progn
       (defvar *aux-dyn* 100)
       (labels ((run-suite (mode)
                  (setf sb-ext:*evaluator-mode* mode)
                  (defun opt-aux-fn (a &optional (b (* a 2) b-p)
                                       &key (k 5 k-p)
                                       &aux (s (+ a b k)) (d (* s 2)) empty (*aux-dyn* (1+ d)))
                    (list a b b-p k k-p s d empty *aux-dyn*))
                  (let* ((dyn-before *aux-dyn*)
                         (r1 (opt-aux-fn 3))
                         (r2 (opt-aux-fn 3 10))
                         (r3 (opt-aux-fn 3 10 :k 7))
                         (dyn-after *aux-dyn*))
                    (list r1 r2 r3 dyn-before dyn-after))))
         (prog1 (list (run-suite :interpret) (run-suite :compile))
           (setf sb-ext:*evaluator-mode* :auto))))",
    "(((3 6 NIL 5 NIL 14 28 NIL 29) (3 10 T 5 NIL 18 36 NIL 37) (3 10 T 7 T 20 40 NIL 41) 100 100) ((3 6 NIL 5 NIL 14 28 NIL 29) (3 10 T 5 NIL 18 36 NIL 37) (3 10 T 7 T 20 40 NIL 41) 100 100))"
);

deftest_ansi!(
    ansi_macro_and_destructuring_lambda_lists_full,
    "(progn
       (defmacro my-if-let (bindings &body (then-form &optional else-form))
         (let ((b (car bindings)))
           `(let (,b)
              (if ,(car b) ,then-form ,else-form))))
       (defmacro dotted-pair-mac (a . rest)
         `(list ,a ',rest))
       (defmacro whole-and-env-mac (&whole w a &optional (b 2) &environment env)
         (declare (ignore env))
         `(list ',(car w) ,a ,b))
       (let ((m1 (my-if-let ((x 10)) (+ x 5) :nope))
             (m2 (my-if-let ((x nil)) (+ x 5) :nope))
             (m3 (my-if-let ((x nil)) (+ x 5)))
             (m4 (dotted-pair-mac (+ 1 2) foo bar))
             (m5 (whole-and-env-mac 7))
             (d1 (destructuring-bind (a b . rest) '(1 2 3 4) (list a b rest)))
             (d2 (destructuring-bind ((a . b) &optional (c 9)) '((1 . 2)) (list a b c)))
             (d3 (destructuring-bind (a &optional ((b c) '(2 3) bc-p)) '(1) (list a b c bc-p)))
             (d4 (destructuring-bind (a &optional ((b c) '(2 3) bc-p)) '(1 (20 30)) (list a b c bc-p)))
             (d5 (destructuring-bind (&key ((:pair (x y)) '(10 20) pair-p)) '(:pair (3 4)) (list x y pair-p)))
             (d6 (destructuring-bind (&whole w a (&whole sub b . r)) '(1 (2 3 4)) (list (length w) a sub b r)))
             (d7 (destructuring-bind (a &rest ((k v) . more)) '(head (k1 1) (k2 2)) (list a k v more)))
             (l1 (macrolet ((ml (a &body (f1 &optional (f2 ''missing)))
                              `(list ,a ,f1 ,f2)))
                   (list (ml 1 :only) (ml 2 :first :second)))))
         (list m1 m2 m3 m4 m5 d1 d2 d3 d4 d5 d6 d7 l1)))",
    "(15 :NOPE NIL (3 (FOO BAR)) (WHOLE-AND-ENV-MAC 7 2) (1 2 (3 4)) (1 2 9) (1 2 3 NIL) (1 20 30 T) (3 4 T) (2 1 (2 3 4) 2 (3 4)) (HEAD K1 1 ((K2 2))) ((1 :ONLY MISSING) (2 :FIRST :SECOND)))"
);

deftest_ansi!(
    ansi_reader_sharpsign_dot_eval,
    "(defun rd-helper (x) (* x 10))
     (list
       '#. (+ 1 2)
       '#.(rd-helper 4)
       '(#+rucl #.(+ 20 22) #-rucl #.(error \"must-not-run\"))
       (eval (read-from-string \"(list #.(+ 10 5) 'ok)\"))
       (handler-case (let ((*read-eval* nil)) (read-from-string \"#.(+ 1 2)\"))
         (reader-error () :read-eval-disabled)
         (error () :read-eval-err)))",
    "(3 40 (42) (15 OK) :READ-EVAL-DISABLED)"
);

deftest_ansi!(
    ansi_deftype_and_compound_typep,
    "(progn
       (deftype small-index () '(integer 0 #.(+ 5 5)))
       (deftype ranged-int (lo hi) `(integer ,lo ,hi))
       (deftype octets () '(unsigned-byte 8))
       (defun check-tc (x)
         (typecase x
           (small-index :small)
           ((and integer (satisfies evenp)) :even-int)
           ((or null cons) :list-like)
           (otherwise :other)))
       (let ((ep-err (handler-case (etypecase :nope (integer 1) (string 2))
                       (type-error () :caught-type-err)
                       (error () :caught-err))))
         (list
           (typep 10 'small-index)
           (typep 11 'small-index)
           (typep 7 '(ranged-int 5 10))
           (typep 4 '(ranged-int (4) 10))
           (typep 255 'octets)
           (typep 256 'octets)
           (typep 5 '(mod 6))
           (typep 6 '(mod 6))
           (typep :b '(member :a :b))
           (typep 42 '(not string))
           (typep 42 '(eql 42))
           (check-tc 8)
           (check-tc 14)
           (check-tc '(1 2))
           (check-tc nil)
           (check-tc \"hi\")
           (nth-value 0 (subtypep 'fixnum 'integer))
           (nth-value 0 (subtypep 'octets 'integer))
           ep-err)))",
    "(T NIL T NIL T NIL T NIL T T T :SMALL :EVEN-INT :LIST-LIKE :LIST-LIKE :OTHER T T :CAUGHT-TYPE-ERR)"
);

deftest_ansi!(
    ansi_defstruct_options_boa_include_copier,
    "(progn
       (defstruct (point
                   (:conc-name pt-)
                   (:constructor make-pt (x &optional (y 0)))
                   (:predicate point?)
                   (:copier dup-pt))
         (x 0 :type real)
         (y 0 :type real)
         (tag (list 'fresh) :read-only t))
       (defstruct (point3d (:include point (z 0)))
         z)
       (defstruct (no-copy-box (:constructor make-no-copy-box ())
                               (:copier nil)
                               (:predicate nil))
         (items (list 1 2)))
       (let* ((p1 (make-pt 3 4))
              (p2 (dup-pt p1))
              (p3 (make-point3d :x 1 :y 2 :z 3))
              (b1 (make-no-copy-box))
              (b2 (make-no-copy-box))
              (ro-err (handler-case (setf (pt-tag p1) 'bad)
                        (error () :read-only-err))))
         (setf (pt-x p2) 99)
         (list
           (point? p1)
           (point? p3)
           (point3d-p p3)
           (point? 42)
           (pt-x p1)
           (pt-y p1)
           (pt-x p2)
           (pt-x p3)
           (point3d-z p3)
           (eq (pt-tag p1) (pt-tag (make-pt 1)))
           (eq (no-copy-box-items b1) (no-copy-box-items b2))
           (fboundp 'copy-no-copy-box)
           (fboundp 'no-copy-box-p)
           ro-err)))",
    "(T T T NIL 3 4 99 1 3 NIL NIL NIL NIL :READ-ONLY-ERR)"
);

deftest_ansi!(
    ansi_array_fill_pointer_and_character_vectors,
    "(let ((s (make-array 4 :element-type 'character :fill-pointer 0 :adjustable t))
           (v (make-array 3 :fill-pointer 0 :initial-element :init :adjustable t)))
       (let ((p1 (vector-push #\\r s))
             (p2 (vector-push #\\u s))
             (p3 (vector-push #\\c s))
             (p4 (vector-push #\\l s))
             (p5 (vector-push #\\! s))
             (pe (vector-push-extend #\\x s)))
         (setf (char s 0) #\\R)
         (let ((popped-s (vector-pop s)))
           (vector-push 10 v)
           (vector-push 20 v)
           (vector-push 30 v)
           (vector-push-extend 40 v)
           (let ((popped-v (vector-pop v)))
             (list
               (stringp s)
               (arrayp s)
               (vectorp s)
               (array-has-fill-pointer-p s)
               (adjustable-array-p s)
               (list p1 p2 p3 p4 p5 pe)
               (string= s \"Rucl\")
               (length s)
               (fill-pointer s)
               popped-s
               (char s 1)
               (array-has-fill-pointer-p v)
               (length v)
               (fill-pointer v)
               (>= (array-total-size v) 4)
               popped-v
               (aref v 1)
               (progn (setf (fill-pointer v) 1) (length v)))))))",
    "(T T T T T (0 1 2 3 NIL 4) T 4 4 #\\x #\\u T 3 3 T 40 20 1)"
);

deftest_ansi!(
    ansi_define_modify_setf_compiler_macro_and_define_constant,
    "(progn
       (defstruct my-cell val)
       (defun (setf cell-scaled) (new-val cell &optional (scale 1))
         (setf (my-cell-val cell) (* new-val scale))
         new-val)
       (defun cell-scaled (cell &optional (scale 1))
         (declare (ignore scale))
         (my-cell-val cell))
       (define-compiler-macro fast-sq (x) `(* ,x ,x))
       (define-modify-macro mulf (factor) *)
       (define-modify-macro appendf (&rest lists) append)
       (define-setf-expander custom-first (pair-expr)
         (let ((g-pair (gensym))
               (g-new (gensym)))
           (values (list g-pair)
                   (list pair-expr)
                   (list g-new)
                   `(progn (rplaca ,g-pair ,g-new) ,g-new)
                   `(car ,g-pair))))
       (alexandria:define-constant +greet+ \"hello\" :test #'string=)
       (alexandria:define-constant +greet+ \"hello\" :test #'string=)
       (let ((c (make-my-cell :val 0))
             (vec (vector 2 5 7))
             (idx 0)
             (p (cons 10 20))
             (lst '(1 2)))
         (let ((ret (setf (cell-scaled c 10) 6)))
           (mulf (aref vec (progn (incf idx) idx)) 10)
           (appendf lst '(3 4))
           (setf (custom-first p) 99)
           (incf (custom-first p) 1)
           (list
             ret
             (my-cell-val c)
             (fboundp '(setf cell-scaled))
             (functionp #'(setf cell-scaled))
             (not (null (compiler-macro-function 'fast-sq)))
             idx
             (aref vec 1)
             lst
             (car p)
             +greet+))))",
    "(6 60 T T T 1 50 (1 2 3 4) 100 \"hello\")"
);

// =========================================================================
// ANSI: ASSERT, DOCUMENTATION + (SETF DOCUMENTATION), LAMBDA-LIST-KEYWORDS,
// CONSTANTLY, PACKAGE operations, and DEFPACKAGE :SHADOW / :IMPORT-FROM
// =========================================================================
deftest_ansi!(
    ansi_assert_documentation_constantly_and_packages,
    "(progn
       (let ((x 1))
         (assert (= x 1) (x) \"bad ~a\" x))
       (let ((err-caught
               (handler-case
                   (progn (assert nil () \"boom ~d\" 7) :nope)
                 (error (e)
                   (not (null (search \"boom 7\" (princ-to-string e))))))))
         (defun doc-test-fn (n) (+ n 1))
         (setf (documentation 'doc-test-fn 'function) \"Adds one\")
         (let* ((fn-doc (documentation 'doc-test-fn 'function))
                (llk-ok (and (boundp 'lambda-list-keywords)
                             (member '&optional lambda-list-keywords)
                             (member '&key lambda-list-keywords)
                             (member '&rest lambda-list-keywords)
                             t))
                (cval (funcall (constantly 42) 1 2 3))
                (cl-pkg (symbol-package 'car))
                (cl-pkg-ok (and (packagep cl-pkg)
                                (string= (package-name cl-pkg) \"COMMON-LISP\")
                                (eq cl-pkg (find-package :common-lisp))))
                (sym-pkg-nil (null (symbol-package (gensym))))
                (unint-nil (null (symbol-package '#:ephemeral)))
                (pkg-a (or (find-package :pkg-test-a) (make-package :pkg-test-a)))
                (pkg-b (or (find-package :pkg-test-b) (make-package :pkg-test-b))))
           (multiple-value-bind (exp-sym st1) (intern \"SHARED-SYM\" pkg-a)
             (export exp-sym pkg-a)
             (multiple-value-bind (f1 st2) (find-symbol \"SHARED-SYM\" pkg-a)
               (import f1 pkg-b)
               (multiple-value-bind (f2 st3) (find-symbol \"SHARED-SYM\" pkg-b)
                 (shadow \"HIDDEN-SYM\" pkg-b)
                 (multiple-value-bind (f3 st4) (find-symbol \"HIDDEN-SYM\" pkg-b)
                   (eval '(defpackage :pkg-test-def
                            (:use :cl)
                            (:shadow #:car)
                            (:import-from :pkg-test-a #:shared-sym)))
                   (let* ((defp (find-package :pkg-test-def))
                          (shadowed-car (find-symbol \"CAR\" defp))
                          (imported-s (find-symbol \"SHARED-SYM\" defp)))
                     (list err-caught
                           fn-doc
                           llk-ok
                           cval
                           cl-pkg-ok
                           sym-pkg-nil
                           unint-nil
                           (eq exp-sym f1)
                           (eq f1 f2)
                           (symbolp f3)
                           st2 st3 st4
                           (eq (symbol-package shadowed-car) defp)
                           (eq imported-s exp-sym)
                           (null st1))))))))))",
    "(T \"Adds one\" T 42 T T T T T T :EXTERNAL :INTERNAL :INTERNAL T T T)"
);

deftest_ansi!(
    ansi_string_coercion_io_syntax_dosymbols_and_bit_vectors,
    "(progn
       (defpackage :dosym-test
         (:use)
         (:intern #:priv-sym)
         (:export #:pub-a #:pub-b))
       (let* ((*print-base* 16)
              (*read-base* 16)
              (io-res (with-standard-io-syntax (list *print-base* *read-base* *print-escape*)))
              (exts nil)
              (alls nil)
              (bv #*1010)
              (bv2 (make-array 3 :element-type 'bit :initial-element 0)))
         (do-external-symbols (s :dosym-test)
           (push (symbol-name s) exts))
         (do-symbols (s :dosym-test)
           (push (symbol-name s) alls))
         (setf (sbit bv2 1) 1)
         (list
           (string \"Ab\")
           (string 'abc)
           (string '#:~a-p)
           (string #\\z)
           io-res
           *print-base*
           (sort exts #'string<)
           (sort alls #'string<)
           (bit-vector-p bv)
           (simple-bit-vector-p bv)
           (typep bv 'simple-bit-vector)
           (typep bv 'bit-vector)
           (length bv)
           (sbit bv 0)
           (aref bv 2)
           (bit bv 3)
           (length bv2)
           (sbit bv2 1)
           (equal bv2 #*010)
           (equal bv2 #*011)
           #4*10)))",
    "(\"Ab\" \"ABC\" \"~A-P\" \"z\" (10 10 T) 16 (\"PUB-A\" \"PUB-B\") (\"PRIV-SYM\" \"PUB-A\" \"PUB-B\") T T T T 4 1 1 0 3 1 T NIL #*1000)"
);

deftest_ansi!(
    ansi_setf_values_and_clos_deferred_initforms,
    "(progn
       ;; Forward reference: fwd-outer mentions fwd-inner in :initform before fwd-inner exists
       (defclass fwd-outer ()
         ((x :initarg :x :initform (make-instance 'fwd-inner))
          (buf :initarg :buf :initform (list 1))))
       (defclass fwd-inner ()
         ((v :initarg :v :initform 42)))
       (defclass fwd-sub (fwd-outer)
         ((y :initarg :y :initform 9)))
       (define-condition fwd-cond (error)
         ((payload :initarg :payload :initform (list 'fresh))))
       (let ((a 0) (b 0) (c 0)
             (xs (list 10 20 30))
             (o1 (make-instance 'fwd-outer))
             (o2 (make-instance 'fwd-outer))
             (o3 (make-instance 'fwd-outer :x 7))
             (s1 (make-instance 'fwd-sub)))
         (let* ((mv1 (multiple-value-list (setf (values a b c) (values 1 2))))
                (snap1 (list a b c))
                (swap-mv (progn (setf (values a b) (values b a)) (list a b)))
                (mv2 (multiple-value-list (setf (values a b) 99)))
                (snap2 (list a b))
                (list-mv (multiple-value-list (setf (values (first xs) (second xs) (caddr xs)) (values 11 22 33))))
                (exp-len (length (multiple-value-list (get-setf-expansion '(values a (cadr xs))))))
                (c1 (handler-case (error 'fwd-cond) (fwd-cond (e) (slot-value e 'payload))))
                (c2 (handler-case (error 'fwd-cond) (fwd-cond (e) (slot-value e 'payload)))))
           (list
             mv1 snap1
             swap-mv
             mv2 snap2
             list-mv xs
             (= exp-len 5)
             (not (eq (slot-value o1 'buf) (slot-value o2 'buf)))
             (slot-value (slot-value o1 'x) 'v)
             (slot-value o3 'x)
             (slot-value (slot-value s1 'x) 'v)
             (slot-value s1 'y)
             (not (eq (slot-value s1 'buf) (slot-value o1 'buf)))
             c1
             (not (eq c1 c2))))))",
    "((1 2 NIL) (1 2 NIL) (2 1) (99 NIL) (99 NIL) (11 22 33) (11 22 33) T T 42 7 42 9 T (FRESH) T)"
);

deftest_ansi!(
    ansi_stream_read_char_read_from_string_and_check_type,
    "(progn
       (let ((s1-forms nil)
             (iters 0))
         (with-input-from-string (s \"  10 (+ 1 2) a b\")
           (tagbody
             loop
             (when (> iters 20)
               (push :infinite-loop s1-forms)
               (go done))
             (incf iters)
             (let ((form (read s nil :eof)))
               (when (eq form :eof) (go done))
               (push form s1-forms))
             (go loop)
             done))
         (let ((ch-seq (with-input-from-string (s \"a b\")
                         (list (read s nil :eof)
                               (peek-char nil s nil :eof)
                               (read-char s)
                               (unread-char #\\b s)
                               (read-char s)
                               (read-char s nil :eof))))
               (pres-seq (with-input-from-string (s \"x y\")
                           (list (read-preserving-whitespace s)
                                 (read-char s)
                                 (read-preserving-whitespace s))))
               (eof-err (with-input-from-string (s \"\")
                          (handler-case (read s)
                            (end-of-file () :eof-ok))))
               (line-seq (with-input-from-string (s \"line1
line2\")
                           (list (read-line s nil :eof)
                                 (read-line s nil :eof)
                                 (read-line s nil :eof))))
               (rfs1 (multiple-value-list (read-from-string \" 123 456\")))
               (rfs2 (multiple-value-list (read-from-string \" 123 456\" t nil :preserve-whitespace t)))
               (rfs3 (multiple-value-list (read-from-string \"abc 999 def\" t nil :start 4 :end 7)))
               (rfs4 (read-from-string \"\" nil :empty))
               (ct-ok (let ((x (list 1))) (check-type x cons)))
               (ct-err (let ((n 42))
                         (handler-case (progn (check-type n cons) :bad)
                           (type-error () :caught))))
               (unimpl-err (handler-case (ed)
                             (undefined-function () :signaled))))
           (list (nreverse s1-forms)
                 ch-seq
                 pres-seq
                 eof-err
                 line-seq
                 rfs1 rfs2 rfs3 rfs4
                 ct-ok ct-err unimpl-err))))",
    "((10 (+ 1 2) A B) (A #\\b #\\b NIL #\\b :EOF) (X #\\  Y) :EOF-OK (\"line1\" \"line2\" :EOF) (123 5) (123 4) (999 7) :EMPTY NIL :CAUGHT :SIGNALED)"
);

deftest_ansi!(
    ansi_make_sequence,
    "(list
       (make-sequence 'list 3 :initial-element :x)
       (make-sequence 'string 3 :initial-element #\\a)
       (make-sequence 'simple-vector 2 :initial-element 9)
       (make-sequence 'bit-vector 4 :initial-element 1)
       (make-sequence '(vector character) 2 :initial-element #\\z))",
    "((:X :X :X) \"aaa\" #(9 9) #*1111 \"zz\")"
);

deftest_ansi!(
    ansi_simple_string_and_simple_vector_p,
    "(list
       (simple-string-p \"abc\")
       (simple-string-p (make-array 3 :element-type 'character :fill-pointer 2))
       (simple-string-p '(a b))
       (simple-vector-p #(1 2 3))
       (simple-vector-p \"abc\")
       (simple-vector-p (make-array 3 :fill-pointer 2)))",
    "(T NIL NIL T NIL NIL)"
);

deftest_ansi!(
    ansi_extended_loop_macro,
    "(list
       ;; Sequential `with` + `for = ... then ...` + `while` + `finally (return ...)`
       (let ((xs '(#\\a #\\b #\\c)))
         (loop with started = nil
               for ch = (pop xs)
               for is-ch = (characterp ch)
               for acc = (list ch) then (append acc (list ch))
               while xs
               finally (return (list started is-ch acc))))
       ;; `for below`, parallel `and`, `for on`, `into` + `if/else`
       (loop for i below 5
             for tail on '(10 20 30 40 50)
             and sum-prev = 0 then (+ sum-prev i)
             if (evenp i) collect (car tail) into evens
             else sum (car tail) into odd-sum
             finally (return (list evens odd-sum sum-prev)))
       ;; `repeat`, `initially`, `downfrom`/`downto`/`by`, `never`, `always`, `thereis`
       (let ((log nil))
         (list
           (loop initially (push :init log)
                 repeat 3
                 for k downfrom 6 to 2 by 2
                 collect k into ks
                 finally (return (list (nreverse log) ks)))
           (loop for n in '(2 4 6) always (evenp n))
           (loop for n in '(2 3 6) never (minusp n))
           (loop for n in '(1 4 7) thereis (when (evenp n) (* n 10)))))
       ;; `named` block + destructuring `for (k . v)` + multiple `do` forms
       (let ((seen 0))
         (loop named outer
               for (k . v) in '((a . 1) (b . 2) (c . 3))
               do (incf seen)
                  (when (eq k 'b)
                    (return-from outer (list seen v)))))
       ;; `being the hash-keys of ht using (hash-value v)`
       (let ((ht (make-hash-table)))
         (setf (gethash :a ht) 10
               (gethash :b ht) 25)
         (loop for k being the hash-keys of ht using (hash-value v)
               when (symbolp k) sum v)))",
    "((NIL T (#\\a #\\b #\\c)) ((10 30 50) 60 10) (((:INIT) (6 4 2)) T T 40) (2 2) 35)"
);

deftest_ansi!(
    ansi_string_designators_princ_keywords_and_seq_if_not,
    "(list
       (string-downcase 'FOO-BAR)
       (string-upcase #\\a)
       (string-capitalize 'hello-world :start 6)
       (format nil \"~A|~S\" :foo :foo)
       (position-if-not #'digit-char-p \"123ab4\" :start 1)
       (find-if-not #'evenp #(2 4 7 8))
       (count-if-not #'zerop '(0 1 0 2 3) :from-end t :start 1 :end 4))",
    "(\"foo-bar\" \"A\" \"HELLO-World\" \"FOO|:FOO\" 3 7 2)"
);

deftest_ansi!(
    ansi_clos_builtin_class_specializers_and_seq_search_keywords,
    "(progn
       (defgeneric bv-dispatch (x))
       (defmethod bv-dispatch ((x string)) :str)
       (defmethod bv-dispatch ((x integer)) :int)
       (defmethod bv-dispatch ((x cons)) :cons)
       (defmethod bv-dispatch ((x symbol)) :sym)
       (defmethod bv-dispatch ((x hash-table)) :ht)
       (defmethod bv-dispatch ((x t)) :other)
       (list
         (bv-dispatch \"hi\")
         (bv-dispatch 42)
         (bv-dispatch '(1 2))
         (bv-dispatch 'foo)
         (bv-dispatch (make-hash-table))
         (bv-dispatch #(1 2))
         (find #\\c \"abcdef\")
         (position #\\( \"a(b)c\" :start 1 :end 4)
         (position #\\b \"abcb\" :from-end t)
         (count #\\a \"banana\" :start 1)
         (find 3 #(1 2 3 4))
         (position \"B\" '(\"a\" \"b\" \"c\") :test #'string-equal)))",
    "(:STR :INT :CONS :SYM :HT :OTHER #\\c 1 3 3 3 1)"
);

deftest_ansi!(
    ansi_num_not_equal_and_copy_seq,
    "(let ((v (make-array 5 :fill-pointer 3 :initial-contents '(10 20 30 40 50)))
           (l (list 1 2 3)))
       (list
         (/= 1 2 3)
         (/= 1 2 1)
         (/= 5 5.0)
         (equal (copy-seq \"hello\") \"hello\")
         (equal (copy-seq l) '(1 2 3))
         (length (copy-seq v))
         (eq (copy-seq l) l)))",
    "(T NIL NIL T T 3 NIL)"
);

deftest_ansi!(
    ansi_list_star_float_eql_complex_ratio_and_sort_key,
    "(list
       (list* 'a)
       (list* 1 2 '(3 4))
       (= (float 3) 3.0)
       (float 5 1.0d0)
       (eql (/ 2 4) (/ 3 6))
       (eql #C(1 2) #C(1 2))
       (sort (list (cons 3 :c) (cons 1 :a) (cons 2 :b)) #'< :key #'car))",
    "(A (1 2 3 4) T 5.0 T T ((1 . :A) (2 . :B) (3 . :C)))"
);

deftest_ansi!(
    ansi_real_div_mod_and_mapc,
    "(let ((seen nil))
       (list
         (multiple-value-list (floor 7.5 2.0))
         (multiple-value-list (ceiling 1.25d0 0.5d0))
         (multiple-value-list (truncate -7.5 2.0))
         (mod 370.5d0 360.0d0)
         (mod -10.0d0 360.0d0)
         (mapc (lambda (x) (push x seen)) '(1 2 3))
         (nreverse seen)))",
    "((3 1.5) (3 -0.25) (-3 -1.5) 10.5 350.0 (1 2 3) (1 2 3))"
);

deftest_ansi!(
    ansi_clos_eql_specializers_and_pushnew_set_diff_keys,
    "(progn
       (defgeneric eql-disp (k))
       (defmethod eql-disp ((k (eql :alpha))) 100)
       (defmethod eql-disp ((k (eql :beta))) 200)
       (defmethod eql-disp ((k symbol)) 300)
       (defmethod eql-disp ((k t)) 400)
       (let ((xs (list \"a\" \"b\")))
         (pushnew \"a\" xs :test #'string=)
         (pushnew \"c\" xs :test #'string=)
         (list
           (eql-disp :alpha)
           (eql-disp :beta)
           (eql-disp 'gamma)
           (eql-disp 99)
           xs
           (set-difference '(\"a\" \"b\" \"c\") '(\"B\") :test #'string-equal))))",
    "(100 200 300 400 (\"c\" \"a\" \"b\") (\"a\" \"c\"))"
);

deftest_ansi!(
    ansi_local_special_declarations_and_radix_ratios,
    "(progn
       (defun add-dyn-x (delta)
         (declare (special dyn-x))
         (incf dyn-x delta))
       (defun read-dyn-y (y)
         (declare (special y))
         (read-dyn-y-inner))
       (defun read-dyn-y-inner ()
         (declare (special y))
         y)
       (list
         (let ((dyn-x 10))
           (declare (special dyn-x))
           (add-dyn-x 5)
           dyn-x)
         (boundp 'dyn-x)
         (read-dyn-y 42)
         (boundp 'y)
         '(#o-101/75 #16rA/F #b101/10)))",
    "(15 NIL 42 NIL (-65/61 2/3 5/2))"
);

deftest_ansi!(
    ansi_clos_accessor_gf_inline_methods_and_float_defaults,
    "(progn
       (defclass acc-box () ((val :initarg :val :accessor acc-val)))
       (defclass empty-acc () ())
       (defmethod acc-val ((b empty-acc)) :empty)
       (defgeneric inline-gf (x)
         (:documentation \"doc\")
         (:method ((x (eql :a))) :got-a)
         (:method (x) (list :other x)))
       (defgeneric csp-e2e (x))
       (defmethod csp-e2e ((x string)) (list :str x))
       (defmethod csp-e2e ((x character)) (csp-e2e (string x)))
       (defmethod csp-e2e (x) (list :t x))
       (list
         (acc-val (make-instance 'acc-box :val 7))
         (acc-val (make-instance 'empty-acc))
         (inline-gf :a)
         (inline-gf 9)
         (csp-e2e \"a\")
         (csp-e2e #\\a)
         (csp-e2e 5)
         (subst 'x '(a b) '(1 (a b) 2) :test #'equalp)
         *read-default-float-format*
         '3.
         '-3.
         '+1.
         (numberp most-positive-single-float)
         (numberp least-positive-single-float)
         (> most-positive-double-float most-positive-single-float)
         (coerce 3/2 *read-default-float-format*)))",
    "(7 :EMPTY :GOT-A (:OTHER 9) (:STR \"a\") (:STR \"a\") (:T 5) (1 X 2) SINGLE-FLOAT 3 -3 1 T T T 1.5)"
);

deftest_ansi!(
    ansi_setf_and_incf_the_place,
    "(let ((x 10)
           (v (vector 1 2 3)))
       (setf (the fixnum x) 20)
       (setf (the fixnum (svref v 1)) 99)
       (incf (the fixnum x) 5)
       (list x (svref v 1)))",
    "(25 99)"
);

deftest_ansi!(
    ansi_loop_of_type_and_initialize_instance_after,
    "(progn
       (defclass measured-str ()
         ((text :initarg :text :accessor ms-text)
          (len :initform 0 :accessor ms-len)))
       (defmethod initialize-instance :after ((obj measured-str) &rest init-args)
         (declare (ignore init-args))
         (setf (ms-len obj) (length (ms-text obj))))
       (let ((m (make-instance 'measured-str :text \"hello\")))
         (list
           (ms-len m)
           (loop for i of-type fixnum from 1 to 4 sum i)
           (loop for k of-type (integer 0 10) downfrom 3 to 1 collect k))))",
    "(5 10 (3 2 1))"
);

deftest_ansi!(
    ansi_defmethod_keyword_defaults_preserved,
    "(progn
       (defvar *rsp* :unset)
       (defgeneric slice-bounds (pat target &key start end real-start-pos))
       (defmethod slice-bounds ((pat string) target
                                &key (start 0)
                                     (end (length target))
                                     ((:real-start-pos *rsp*) 77))
         (list pat start end *rsp*))
       (list
         (slice-bounds \"a\" \"hello\")
         (slice-bounds \"b\" \"hello\" :start 1 :end 4 :real-start-pos 99)
         *rsp*))",
    "((\"a\" 0 5 77) (\"b\" 1 4 99) :UNSET)"
);

deftest_ansi!(
    ansi_named_character_literals,
    "(mapcar #'char-code
       (list #\\Space #\\Newline #\\Linefeed #\\Tab #\\Return #\\Backspace #\\Page #\\Rubout #\\Nul))",
    "(32 10 10 9 13 8 12 127 0)"
);

deftest_ansi!(
    ansi_check_type_pass_and_error,
    "(let ((x 42)
           (y \"oops\")
           (spec (list 'in #(1 2 3)))
           (calls 0))
       (list
         (check-type x integer)
         (check-type spec (cons symbol (cons vector null)) \"a split spec\")
         (check-type (progn (incf calls) x) integer)
         calls
         (handler-case (check-type y integer)
           (type-error () :caught))))",
    "(NIL NIL NIL 1 :CAUGHT)"
);

deftest_ansi!(
    ansi_multi_method_dispatch_and_every_sequences,
    "(progn
       (defclass eseq-box ()
         ((actual-seq :initarg :actual-seq :accessor eseq-actual)))
       (defgeneric equalp-seq (x y)
         (:method (x y) (equalp x y))
         (:method ((x cons) (y cons))
           (and (loop while (and (consp x) (consp y))
                      always (equalp-seq (pop x) (pop y)))
                (equalp-seq x y)))
         (:method ((x vector) (y vector))
           (and (= (length x) (length y))
                (every #'equalp-seq x y)))
         (:method ((x eseq-box) y) (equalp-seq (eseq-actual x) y))
         (:method (x (y eseq-box)) (equalp-seq x (eseq-actual y))))
       (let ((e (make-instance 'eseq-box :actual-seq '(#\\a #\\b))))
         (list
           (equalp-seq e e)
           (equalp-seq '(#\\a #\\b) e)
           (equalp-seq \"ab\" \"ab\")
           (equalp-seq 42 42)
           (every #'< '(1 2 3) #(2 3 4))
           (every #'char= \"abc\" \"abc\")
           (some #'= '(1 2) '(9 2))
           (eq 'sb-sequence:length 'cl:length))))",
    "(T T T T T T T NIL)"
);

deftest_ansi!(
    ansi_format_float_width_case_directives,
    "(list
       (format nil \"~,3f\" 1.23456)
       (format nil \"~8,2f\" 3.5)
       (format nil \"~2,'0x\" 10)
       (format nil \"~:@(~2,'0x~)\" 10)
       (format nil \"~(~A~)\" \"HeLLo\")
       (format nil \"~@(~A~)\" \"hello world\")
       (format nil \"~:(~A~)\" \"hello world\")
       (format nil \"~5,'0d\" 42))",
    "(\"1.235\" \"    3.50\" \"0A\" \"0A\" \"hello\" \"Hello world\" \"Hello World\" \"00042\")"
);

deftest_ansi!(
    ansi_split_sequence_from_end_key_and_if,
    "(list
       (multiple-value-list (split-sequence:split-sequence #\\; \"a;;b;c\" :from-end t :count 1))
       (multiple-value-list (split-sequence:split-sequence #\\; \"a;;b;c\" :from-end t :remove-empty-subseqs t :count 2))
       (multiple-value-list (split-sequence:split-sequence #\\A \"abracadabra\" :key #'char-upcase))
       (multiple-value-list (split-sequence:split-sequence-if #'evenp #(1 2 3 4 5) :from-end t :count 1))
       (multiple-value-list (split-sequence:split-sequence-if #'digit-char-p \"a1b2c\"))
       (multiple-value-list (split-sequence:split-sequence nil '(nil nil 1 nil 2 3) :count 0 :remove-empty-subseqs t)))",
    "(((\"c\") 4) ((\"b\" \"c\") 1) ((\"\" \"br\" \"c\" \"d\" \"br\" \"\") 11) ((#(5)) 3) ((\"a\" \"b\" \"c\") 5) (NIL 2))"
);

deftest_ansi!(
    ansi_p23_stdlib_builtins_and_conditions,
    "(progn
       (define-condition my-syntax-err (simple-error)
         ((pos :initarg :pos :reader my-err-pos)))
       (let ((v (make-array 2 :adjustable t :initial-contents '(10 20)))
             (s (make-array 3 :element-type 'character :adjustable t :initial-contents \"abc\")))
         (adjust-array v 4 :initial-element 99)
         (adjust-array s 5 :initial-element #\\z)
         (list
           (constantp 42)
           (constantp :kw)
           (constantp 'x)
           (constantp '(quote x))
           (constantp '(+ 1 2))
           v
           s
           (array-element-type \"abc\")
           (array-element-type #*101)
           (array-element-type #(1 2))
           (encode-universal-time 0 0 0 21 12 1940 0)
           (with-output-to-string (out)
             (write-string \"hello world\" out :start 1 :end 5)
             (write-char #\\! out))
           (with-standard-io-syntax
             (handler-case
                 (error 'my-syntax-err :pos 4 :format-control \"bad ~A at ~D\" :format-arguments '(tok 4))
               (simple-error (c)
                 (format nil \"~D: ~?\"
                         (my-err-pos c)
                         (simple-condition-format-control c)
                         (simple-condition-format-arguments c))))))))",
    "(T T NIL T NIL #(10 20 99 99) \"abczz\" CHARACTER BIT T 1292889600 \"ello!\" \"4: bad TOK at 4\")"
);

deftest_ansi!(
    ansi_p23_cl_ppcre_captures_split_and_replace,
    "(flet ((how-many (target-string start end match-start match-end reg-starts reg-ends)
             (declare (ignore target-string start end match-start match-end))
             (format nil \"~A\" (- (svref reg-ends 0) (svref reg-starts 0))))
           (how-many-simple (match first-reg)
             (declare (ignore match))
             (format nil \"~A\" (length first-reg))))
       (list
         (multiple-value-list (cl-ppcre:scan-to-strings \"([^b])*b\" \"aaabd\"))
         (multiple-value-list (cl-ppcre:scan-to-strings \"(([^b])*)b\" \"aaabd\"))
         (cl-ppcre:split \"\\\\s*\" \"foo bar   baz\")
         (cl-ppcre:split \"(\\\\s+)\" \"foo bar   baz\" :with-registers-p t)
         (cl-ppcre:split \"(,)|(;)\" \"foo,bar;baz\" :with-registers-p t)
         (cl-ppcre:split \"(,)|(;)\" \"foo,bar;baz\" :with-registers-p t :omit-unmatched-p t)
         (cl-ppcre:split \":\" \"a:b:c::\" :limit -1)
         (cl-ppcre:regex-replace-all \"(?i)fo+\" \"foo Fooo FOOOO bar\" \"frob\" :preserve-case t)
         (cl-ppcre:regex-replace-all \"(?i)f(o+)\" \"foo Fooo FOOOO bar\" \"fr\\\\1b\" :preserve-case t)
         (cl-ppcre:regex-replace-all \"{(\\\\S+?)}\" \"a{..}b{...}\" (list \"[\" #'how-many \"]\"))
         (cl-ppcre:regex-replace-all \"{(\\\\S+?)}\" \"a{..}b{...}\" (list \"[\" #'how-many-simple \"]\") :simple-calls t)))",
    "((\"aaab\" #(\"a\")) (\"aaab\" #(\"aaa\" \"a\")) (\"f\" \"o\" \"o\" \"b\" \"a\" \"r\" \"b\" \"a\" \"z\") (\"foo\" \" \" \"bar\" \"   \" \"baz\") (\"foo\" \",\" NIL \"bar\" NIL \";\" \"baz\") (\"foo\" \",\" \"bar\" \";\" \"baz\") (\"a\" \"b\" \"c\" \"\" \"\") \"frob Frob FROB bar\" \"froob Frooob FROOOOB bar\" \"a[2]b[3]\" \"a[2]b[3]\")"
);

deftest_ansi!(
    ansi_p23_cl_ppcre_edge_fixes,
    "(progn
       (defvar *p23-default-str* \"initial\")
       (define-condition custom-parse-err (simple-error)
         ((source :initarg :source :reader custom-parse-err-source)
          (pos :initarg :pos :reader custom-parse-err-pos))
         (:default-initargs :pos nil :source *p23-default-str*))
       (let* ((pair (list 1 2 3))
              (one (list 42))
              (s (copy-seq \"abcdef\"))
              (lst (list 1 2 3 4))
              (disp-str (make-array 3 :element-type 'character :displaced-to \"abcdef\" :displaced-index-offset 2))
              (backing (make-array 4 :initial-contents '(10 20 30 40)))
              (disp-vec (make-array 2 :displaced-to backing :displaced-index-offset 1)))
         (setf (subseq s 1 4) \"XYZ\")
         (setf (subseq lst 1 3) '(9 8))
         (setf (aref disp-vec 0) 99)
         (list
           (eq (cddr pair) (last pair))
           (eq one (last one))
           (null (last pair 0))
           (loop for x in '(1 2 3) nconc (list x))
           s
           lst
           disp-str
           (string= disp-str \"cde\")
           (aref backing 1)
           (cl-ppcre:regex-replace-all \"[^a-z]\" \"xx:a+b:yy\" \"!\" :start 3 :end 6)
           (let ((*p23-default-str* \"fallback\"))
             (handler-case
                 (error 'custom-parse-err :pos 4 :format-control \"bad ~A\" :format-arguments '(tok))
               (custom-parse-err (c)
                 (list (custom-parse-err-source c) (custom-parse-err-pos c)
                       (simple-condition-format-control c) (simple-condition-format-arguments c))))))))",
    "(T T T (1 2 3) \"aXYZef\" (1 9 8 4) \"cde\" T 99 \"a!b\" (\"fallback\" 4 \"bad ~A\" (TOK)))"
);

deftest_ansi!(
    ansi_p23_both_case_and_map,
    "(let ((acc 0))
       (list
         (both-case-p #\\a)
         (both-case-p #\\Z)
         (both-case-p #\\5)
         (both-case-p #\\Space)
         (map 'list #'+ '(1 2 3) '(10 20 30))
         (map 'string #'char-upcase \"abC\")
         (map 'vector #'list '(1 2) '(3 4 5))
         (map nil (lambda (x) (incf acc x)) #(1 2 3 4))
         acc))",
    "(T T NIL NIL (11 22 33) \"ABC\" #((1 3) (2 4)) NIL 10)"
);

deftest_ansi!(
    ansi_p25_arbitrary_precision_bignums_ratios_and_floats,
    "(let* ((e50 (expt 10 50))
            (b200 (expt 2 200))
            (lit 12345678901234567890123456789012345678901234567890)
            (big-ratio 100000000000000000000000000000000000000000000000002/4)
            (scaled (/ (* 52 e50) 10)))
       (list
         (prin1-to-string e50)
         (typep e50 'bignum)
         (eql (* (expt 10 25) (expt 10 25)) e50)
         (= (- b200 (expt 2 199)) (expt 2 199))
         (> (+ lit 1) lit)
         (< (- lit) lit)
         (= (abs (- lit)) lit)
         (prin1-to-string big-ratio)
         (= (float scaled 1.0d0) 5.2d50)
         (multiple-value-bind (q r) (truncate (+ e50 7) 10)
           (list (= q (expt 10 49)) (= r 7)))
         (= (gcd (* e50 6) (* e50 15)) (* e50 3))
         (eql (ash 1 200) b200)
         (integer-length b200)
         (logbitp 200 b200)
         (logbitp 199 b200)
         (eql (logand (+ b200 5) b200) b200)
         (let ((r (random e50)))
           (and (<= 0 r) (< r e50)))))",
    "(\"100000000000000000000000000000000000000000000000000\" T T T T T T \"50000000000000000000000000000000000000000000000001/2\" T (T T) T T 201 T NIL T T)"
);

deftest_ansi!(
    ansi_p25_restarts_and_recursion_safety,
    "(progn
       (defun p25-compiled-signaler (x)
         (if (< x 0)
             (restart-case (error \"negative ~A\" x)
               (use-abs () (abs x)))
             (invoke-restart 'outer-recover (+ x 5))))
       (let ((w-flag nil))
         (list
           (multiple-value-list (with-simple-restart (skip \"Skip step\") 42))
           (multiple-value-list
             (with-simple-restart (explain \"Ignore ~A\" 'failure)
               (invoke-restart 'explain)))
           (restart-case
               (progn
                 (unless (find-restart 'fix-it) (error \"missing restart\"))
                 (invoke-restart 'fix-it 99))
             (fix-it (v) (+ v 1)))
           (handler-bind ((error #'continue))
             (cerror \"keep going\" \"recoverable boom\")
             :after-cerror)
           (handler-bind ((warning (lambda (c) (setq w-flag c) (muffle-warning c))))
             (warn \"noisy warning\")
             (not (null w-flag)))
           (block out
             (restart-bind ((bounce (lambda (v) (return-from out (* v 3)))))
               (handler-bind ((error (lambda (c) (declare (ignore c)) (invoke-restart 'bounce 14))))
                 (error \"boom\"))))
           (restart-case (p25-compiled-signaler 10)
             (outer-recover (v) (* v 2)))
           (let ((sb-ext:*evaluator-mode* :interpret))
             (labels ((inf (n) (+ 1 (inf (1+ n)))))
               (multiple-value-bind (v err)
                   (handler-case (inf 0)
                     (storage-condition (c) (values nil c)))
                 (and (null v) (not (null err))))))
           (let ((sb-ext:*evaluator-mode* :compile))
             (defun p25-compiled-restarts (trigger)
               (block done
                 (with-simple-restart (abort-inner \"Abort inner\")
                   (handler-bind ((error (lambda (c) (declare (ignore c)) (invoke-restart 'bounce-inner 9))))
                     (restart-bind ((bounce-inner (lambda (n) (return-from done (* n 3)))))
                       (when trigger (error \"boom\"))
                       7)))))
             (compile 'p25-compiled-restarts)
             (defun p25-compiled-wsr ()
               (with-simple-restart (p25-bogus-op \"desc\") 42))
             (compile 'p25-compiled-wsr)
             (list (p25-compiled-restarts nil)
                   (p25-compiled-restarts t)
                   (p25-compiled-wsr))))))",
    "((42) (NIL T) 100 :AFTER-CERROR T 42 30 T (7 27 42))"
);

#[test]
fn ansi_p25_asdf_central_registry_and_oos() {
    let base = std::env::temp_dir().join(format!("rucl_p25_asdf_{}", std::process::id()));
    let lib_dir = base.join("p25-lib");
    let app_dir = base.join("p25-app");
    let app_src = app_dir.join("src");
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&lib_dir).unwrap();
    std::fs::create_dir_all(&app_src).unwrap();

    std::fs::write(
        lib_dir.join("p25-lib.asd"),
        r#"(defsystem :p25-lib
             :version "1.0.0"
             :serial t
             :components ((:file "pkg")
                          (:file "math")))"#,
    )
    .unwrap();
    std::fs::write(
        lib_dir.join("pkg.lisp"),
        "(defpackage :p25-lib (:use :cl) (:export #:square))",
    )
    .unwrap();
    std::fs::write(
        lib_dir.join("math.lisp"),
        "(in-package :p25-lib) (defun square (x) (* x x))",
    )
    .unwrap();

    std::fs::write(
        app_dir.join("p25-app.asd"),
        r#"#.(unless (or #+asdf3.1 (version<= "3.1" (asdf-version)))
               (error "Need ASDF 3.1+"))
           (defsystem :p25-app
             :depends-on (:p25-lib)
             :pathname "src/"
             :components ((:file "use" :depends-on ("pkg"))
                          (:file "pkg"))
             :in-order-to ((test-op (test-op :p25-app/tests))))
           (defsystem :p25-app/tests
             :depends-on (:p25-app)
             :components ((:file "tests"))
             :perform (test-op (o c) (symbol-call :p25-app :run-checks)))"#,
    )
    .unwrap();
    std::fs::write(
        app_src.join("pkg.lisp"),
        "(defpackage :p25-app (:use :cl :p25-lib) (:export #:sum-sq #:run-checks))",
    )
    .unwrap();
    std::fs::write(
        app_src.join("use.lisp"),
        "(in-package :p25-app) (defun sum-sq (a b) (+ (square a) (square b))) (defun run-checks () (= (sum-sq 3 4) 25))",
    )
    .unwrap();
    std::fs::write(
        app_dir.join("tests.lisp"),
        "(in-package :p25-app) (defparameter *loaded-test-file* t)",
    )
    .unwrap();

    let lib_s = lib_dir.display().to_string().replace('\\', "/");
    let app_s = app_dir.display().to_string().replace('\\', "/");
    let lisp = format!(
        "(push \"{lib_s}/\" asdf:*central-registry*)
         (push \"{app_s}/\" asdf:*central-registry*)
         (asdf:oos 'asdf:load-op :p25-app)
         (let ((ok (asdf:test-system :p25-app)))
           (list (uiop:version<= \"3.1\" (asdf:asdf-version))
                 (not (null (asdf:find-system :p25-lib)))
                 (not (null (asdf:find-system :p25-app/tests)))
                 (p25-app:sum-sq 3 4)
                 p25-app::*loaded-test-file*
                 ok))"
    );

    let mut vm = rucl_vm::Vm::new();
    let val = vm
        .eval_str(&lisp)
        .expect("ASDF multi-system load/test should succeed");
    assert_eq!(vm.heap.prin1(val), "(T T T 25 T T)");
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn ansi_p25_remove_and_delete_sequences() {
    let mut vm = Vm::new();
    let val = vm
        .eval_str(
            "(list
               (remove 2 '(1 2 3 2 4 2) :count 2)
               (remove 2 '(1 2 3 2 4 2) :count 2 :from-end t)
               (delete :b '(:a :b :c :b) :start 2)
               (remove #\\a \"banana\")
               (remove 2 #(1 2 3 2) :test #'=)
               (remove-if #'evenp '(1 2 3 4 5) :start 1 :end 4)
               (delete-if-not #'oddp '(1 2 3 4 5))
               (remove 'x '((x 1) (y 2) (x 3)) :key #'car))",
        )
        .expect("REMOVE/DELETE sequence suite should evaluate cleanly");
    assert_eq!(
        vm.heap.prin1(val),
        "((1 3 4 2) (1 2 3 4) (:A :B :C) \"bnn\" #(1 3) (1 3 5) (1 3 5) ((Y 2)))"
    );
}

#[test]
fn ansi_p25_readtable_basics() {
    let mut vm = Vm::new();
    let val = vm
        .eval_str(
            "(let ((rt (copy-readtable))
                   (std (copy-readtable nil)))
               (list (readtablep *readtable*)
                     (readtablep rt)
                     (readtablep std)
                     (eq rt *readtable*)
                     (readtable-case *readtable*)
                     (readtable-case rt)))",
        )
        .expect("Readtable operations should evaluate cleanly");
    assert_eq!(vm.heap.prin1(val), "(T T T NIL :UPCASE :UPCASE)");
}

#[test]
fn ansi_p25_tree_equal_subseq_arrays_and_rotate_byte() {
    let mut vm = Vm::new();
    let val = vm
        .eval_str(
            "(progn
               (require :sb-rotate-byte)
               (let ((a (make-array '(2 3) :initial-element 5)))
                 (setf (row-major-aref a 4) 99)
                 (list (tree-equal '(\"a\" \"b\") '(\"a\" \"b\") :test #'equal)
                       (tree-equal '((a . 1) b) '((a . 1) b) :test-not (lambda (x y) (not (eql x y))))
                       (subseq #(10 20 30 40) 1 3)
                       (subseq #(10 20 30) 1)
                       (multiple-value-list (array-displacement a))
                       (row-major-aref a 0)
                       (row-major-aref a 4)
                       (sb-rotate-byte:rotate-byte 3 (byte 32 0) 3)
                       (sb-rotate-byte:rotate-byte 6 (byte 8 0) -3))))",
        )
        .expect("TREE-EQUAL/SUBSEQ/ARRAY/ROTATE-BYTE tests should evaluate");
    assert_eq!(
        vm.heap.prin1(val),
        "(T T #(20 30) #(20 30) (NIL 0) 5 99 24 -129)"
    );
}

#[test]
fn ansi_p26_tier1_no_bailouts() {
    let mut vm = Vm::new();
    let val = vm
        .eval_str(
            "(progn
               (defclass p26-box () ((x :initarg :x :accessor p26-box-x)))
               (defun p26-dolist-dotimes (lst n)
                 (let ((acc 0))
                   (dolist (x lst)
                     (when (> x 10) (return (- x)))
                     (incf acc x))
                   (dotimes (i n acc)
                     (incf acc i))))
               (defun p26-dbind (tree)
                 (destructuring-bind (a (b &optional (c 10)) &key (k 2)) tree
                   (+ a b c k)))
               (defun p26-mvs-mvp1 (x y)
                 (let ((a 0) (b 0))
                   (let ((p (multiple-value-setq (a b) (values x y 99)))
                         (m (multiple-value-list
                              (multiple-value-prog1 (values (+ x 1) (+ y 2))
                                (setq a (+ a 10))))))
                     (list p a b m))))
               (defun p26-rotate-shift-psetf (a b c)
                 (psetf a b b a)
                 (rotatef a b c)
                 (let ((old (shiftf a b c 99)))
                   (list old a b c)))
               (defun p26-sym-mac-and-wots (s)
                 (macrolet ((twice (z) `(+ ,z ,z)))
                   (symbol-macrolet ((bump (twice 5)))
                     (with-output-to-string (out)
                       (princ bump out)
                       (with-input-from-string (in s)
                         (princ (read in) out))))))
               (defun p26-slot-and-subseq (box str)
                 (let ((s (copy-seq str)))
                   (setf (slot-value box 'x) 42)
                   (setf (subseq s 1 3) \"ZZ\")
                   (list (slot-value box 'x) s)))
               (defun p26-ew-ltv ()
                 (list (eval-when (:execute) 7)
                       (eval-when (:compile-toplevel) 8)
                       (load-time-value (+ 20 22))))
               (defun (setf p26-acc) (v box)
                 (setf (p26-box-x box) v))
               (defun p26-setf-fn-ref (box v)
                 (funcall #'(setf p26-acc) v box))
               (dolist (fn '(p26-dolist-dotimes p26-dbind p26-mvs-mvp1
                             p26-rotate-shift-psetf p26-sym-mac-and-wots
                             p26-slot-and-subseq p26-ew-ltv p26-setf-fn-ref))
                 (compile fn))
               (let ((b (make-instance 'p26-box :x 1)))
                 (list
                   (every (lambda (fn)
                            (not (null (search \"FUNCTION 2:\" (format nil \"~S\" (symbol-function fn))))))
                          '(p26-dolist-dotimes p26-dbind p26-mvs-mvp1
                            p26-rotate-shift-psetf p26-sym-mac-and-wots
                            p26-slot-and-subseq p26-ew-ltv p26-setf-fn-ref))
                   (p26-dolist-dotimes '(1 2 3) 4)
                   (p26-dolist-dotimes '(1 15 3) 4)
                   (p26-dbind '(1 (2 3) :k 4))
                   (p26-dbind '(1 (2)))
                   (p26-mvs-mvp1 5 6)
                   (p26-rotate-shift-psetf 1 2 3)
                   (p26-sym-mac-and-wots \"abc\")
                   (p26-slot-and-subseq b \"hello\")
                   (p26-ew-ltv)
                   (progn (p26-setf-fn-ref b 77) (p26-box-x b)))))",
        )
        .expect("Phase 26 Tier-1 no-bailout test should evaluate cleanly");
    assert_eq!(
        vm.heap.prin1(val),
        "(T 12 7 10 15 (5 15 6 (6 8)) (1 3 2 99) \"10ABC\" (42 \"hZZlo\") (7 NIL 42) 77)"
    );
}

#[test]
fn ansi_p26_clos_cache_and_invalidation() {
    let mut vm = Vm::new();
    let val = vm
        .eval_str(
            "(progn
               (defclass p26-base () ((v :initarg :v :reader p26-v)))
               (defclass p26-sub (p26-base) ())
               (defgeneric p26-op (x y))
               (defmethod p26-op ((x p26-base) y) (+ (p26-v x) y))
               (defmethod p26-op ((x p26-sub) y) (* (p26-v x) y))
               (defgeneric p26-comb (x))
               (defmethod p26-comb ((x p26-base)) (list 'base (p26-v x)))
               (defmethod p26-comb :before ((x p26-sub)) nil)
               (defmethod p26-comb ((x p26-sub)) (cons 'sub (call-next-method)))
               (defun p26-call-loop (a b k)
                 (let ((sum 0))
                   (dotimes (i 20) (incf sum (p26-op a i)))
                   (dotimes (i 20) (incf sum (p26-op b i)))
                   (list sum (p26-comb b) (p26-op k 3))))
               (compile 'p26-call-loop)
               (let ((a (make-instance 'p26-base :v 10))
                     (b (make-instance 'p26-sub :v 10)))
                 (let ((r1 (p26-call-loop a b a)))
                   ;; Dynamically redefine specialized + eql methods after cache warmup.
                   (defmethod p26-op ((x p26-sub) y) (+ 1000 (* (p26-v x) y)))
                   (defmethod p26-op ((x integer) (y (eql 3))) (+ x 777))
                   (let ((r2 (p26-call-loop a b 5)))
                     (list r1 r2)))))",
        )
        .expect("CLOS dispatch cache & invalidation test should evaluate");
    // Before redefinition: a => sum_{0..19}(10+i)=390, b => sum_{0..19}(10*i)=1900 => 2290; (p26-op a 3)=13
    // After redefinition: b => 20*1000 + 1900 = 21900, + 390 = 22290; (p26-op 5 3)=782
    assert_eq!(
        vm.heap.prin1(val),
        "((2290 (SUB BASE 10) 13) (22290 (SUB BASE 10) 782))"
    );
}

#[test]
fn ansi_p26_fast_opcodes_and_const_fold() {
    let mut vm = Vm::new();
    let val = vm
        .eval_str(
            "(progn
               (defun p26-folded ()
                 (mod (expt 12345 19) 1000000007))
               (defun p26-fast-ops (s vec n)
                 (let ((c (schar s 1))
                       (v (svref vec 2)))
                   (list c
                         (char s 0)
                         (char-code c)
                         (code-char (+ (char-code c) 1))
                         (char= c #\\b)
                         (logand (logior (ash n 2) 3) 255)
                         (logxor n 5)
                         (mod n 7)
                         v
                         (zerop (- n 19))
                         (minusp (- n))
                         (plusp n))))
               (compile 'p26-folded)
               (compile 'p26-fast-ops)
               (list (p26-folded)
                     (p26-fast-ops \"abc\" #(10 20 30) 19)
                     (with-output-to-string (*standard-output*) (disassemble #'p26-folded))
                     (with-output-to-string (*standard-output*) (disassemble #'p26-fast-ops))))",
        )
        .expect("Fast opcodes & const fold test should evaluate");
    let items = vm.heap.list_to_vec(val).unwrap();
    assert_eq!(vm.heap.prin1(items[0]), "879946123");
    assert_eq!(
        vm.heap.prin1(items[1]),
        "(#\\b #\\a 98 #\\c T 79 22 5 30 T T T)"
    );
    let dis_folded = vm.heap.get_str(items[2]).unwrap();
    assert!(
        !dis_folded.contains("CallGlobal"),
        "p26-folded must constant-fold without CallGlobal, got:\n{dis_folded}"
    );
    let dis_fast = vm.heap.get_str(items[3]).unwrap();
    for expected in [
        "Schar", "CharCode", "CodeChar", "CharEq2", "Ash", "Logior2", "Logand2", "Logxor2", "Mod2",
        "Zerop", "Minusp", "Plusp",
    ] {
        assert!(
            dis_fast.contains(expected),
            "p26-fast-ops must emit {expected}, got:\n{dis_fast}"
        );
    }
    assert_eq!(
        dis_fast.matches("CallGlobal").count(),
        1,
        "p26-fast-ops should only CallGlobal for LIST, got:\n{dis_fast}"
    );
}

#[test]
fn ansi_p26_jit_widened() {
    let mut vm = Vm::new();
    let val = vm
        .eval_str(
            "(progn
               (defun p26-jit-opt (a &optional (b 10))
                 (let ((acc 0))
                   (dotimes (i b acc)
                     (setq acc (+ acc (logand (+ a i) 7))))))
               (defun p26-jit-dfloat (lat min-lat max-lat &optional (n 25))
                 (let ((lo min-lat)
                       (hi max-lat)
                       (bits 0))
                   (dotimes (i n bits)
                     (let ((mid (/ (+ lo hi) 2.0d0)))
                       (if (>= lat mid)
                           (progn
                             (setq bits (logior (ash bits 1) 1))
                             (setq lo mid))
                           (progn
                             (setq bits (ash bits 1))
                             (setq hi mid)))))))
               (defun p26-jit-bits-chars (ch k)
                 (let ((code (char-code ch)))
                   (+ (logxor (logand (ash code 2) 255) (mod k 7))
                      (if (char= (code-char code) ch) 1 0)
                      (if (zerop (- k k)) 10 0)
                      (if (plusp k) 2 0)
                      (if (minusp (- k)) 3 0))))
               (defun p26-jit-div-shift (a b s)
                 (list (/ a b) (if (integerp a) (ash a s) 0) (mod a b)))
               (defun p26-jit-caller (x)
                 (+ (p26-jit-opt x) (p26-jit-opt x 4)))
               (let ((tier0-df (p26-jit-dfloat 37.7749d0 -90.0d0 90.0d0)))
                 (dolist (fn '(p26-jit-opt p26-jit-dfloat p26-jit-bits-chars p26-jit-div-shift p26-jit-caller))
                   (compile fn))
                 ;; Warm up JIT (> 128 calls in :auto mode promotes non-loop chunks too).
                 (dotimes (i 135) (declare (ignore i))
                   (p26-jit-opt 3)
                   (p26-jit-opt 3 5)
                   (p26-jit-dfloat 37.7749d0 -90.0d0 90.0d0)
                   (p26-jit-bits-chars #\\A 19)
                   (p26-jit-div-shift 4.0d0 2.0d0 3)
                   (p26-jit-div-shift -42 5 -3)
                   (p26-jit-caller 3))
                 (list
                   (p26-jit-opt 3)
                   (p26-jit-opt 3 5)
                   (list (p26-jit-dfloat 37.7749d0 -90.0d0 90.0d0) tier0-df)
                   (p26-jit-bits-chars #\\A 19)
                   ;; Exact deopt fallbacks (ratio division & bignum shift) must match ANSI CL:
                   (p26-jit-div-shift 3 2 62)
                   (list (p26-jit-div-shift -42 5 -3) (p26-jit-caller 3)))))",
        )
        .expect("Widened Tier-2 JIT test should evaluate cleanly");
    // p26-jit-opt 3 (10 iters): (3+4+5+6+7+0+1+2+3+4) = 35
    // p26-jit-opt 3 5: (3+4+5+6+7) = 25
    // p26-jit-bits-chars #\A (65) k=19: (65<<2=260 & 255 = 4) xor (19%7=5) = 1; + 1 + 10 + 2 + 3 = 17
    // p26-jit-div-shift -42 5 -3: (-42/5, -42>>3 = -6, -42 mod 5 = 3)
    // p26-jit-caller 3: p26-jit-opt(3)=35 + p26-jit-opt(3,4)=(3+4+5+6)=18 -> 53
    let items = vm.heap.list_to_vec(val).unwrap();
    assert_eq!(vm.heap.prin1(items[0]), "35");
    assert_eq!(vm.heap.prin1(items[1]), "25");
    let df_pair = vm.heap.list_to_vec(items[2]).unwrap();
    assert_eq!(df_pair[0], df_pair[1]);
    assert!(df_pair[0].as_fixnum().is_some_and(|n| n > 0));
    assert_eq!(vm.heap.prin1(items[3]), "17");
    assert_eq!(vm.heap.prin1(items[4]), "(3/2 13835058055282163712 1)");
    assert_eq!(vm.heap.prin1(items[5]), "((-42/5 -6 3) 53)");

    // Also verify all targeted functions compiled cleanly to ARM64 native code!
    for fname in [
        "P26-JIT-OPT",
        "P26-JIT-DFLOAT",
        "P26-JIT-BITS-CHARS",
        "P26-JIT-CALLER",
    ] {
        let sym = vm
            .heap
            .symbols
            .find_in(vm.heap.symbols.cl_user_pkg, fname)
            .expect("symbol exists");
        let fn_val = vm.heap.symbols.get(sym).function;
        let bc_idx = match fn_val.as_function() {
            Some((2, i)) => i as usize,
            Some((0, ci)) => vm.closures[ci as usize].compiled_bc.unwrap() as usize,
            other => panic!("{fname} unexpected fn kind {other:?}"),
        };
        if cfg!(target_arch = "aarch64") {
            assert!(
                vm.bytecode_chunks[bc_idx].jit_code.is_some(),
                "{fname} MUST compile to Tier-2 native ARM64 JIT"
            );
        }
    }
}

#[test]
fn ansi_p27_jit_strings_vectors_closures_dyn() {
    let mut vm = Vm::new();
    let val = vm
        .eval_str(
            "(progn
               (defvar *p27-dyn* 10)
               (defvar *p27-hits* 0)

               ;; 1. Strings (short & heap), vectors, schar, setf schar, aref, length, eql
               (defun p27-str-scan (s v)
                 (declare (optimize (speed 3)))
                 (let ((n (length s))
                       (sum 0))
                   (dotimes (i n)
                     (let ((ch (schar s i)))
                       (incf sum (char-code ch))
                       (when (eql ch #\\a)
                         (setf (schar s i) #\\Z))))
                   (setf (aref v 1) (+ (aref v 0) (length v)))
                   (+ sum (aref v 1))))

               ;; 2. Global + dynamic binding + error unwind
               (defun p27-dyn-global (failp)
                 (declare (optimize (speed 3)))
                 (let ((*p27-dyn* (+ *p27-dyn* 100)))
                   (when failp
                     (error \"p27-boom\"))
                   *p27-dyn*))

               ;; 3. Closures (BoxLocal/GetCellLocal/SetCellLocal/GetUpval/SetUpval/MakeClosure/CallIndirect)
               (defun p27-make-acc (init)
                 (declare (optimize (speed 3)))
                 (let ((acc init))
                   (lambda (delta)
                     (setf acc (+ acc delta))
                     acc)))

               (defun p27-use-acc (fn n)
                 (declare (optimize (speed 3)))
                 (let ((last 0))
                   (dotimes (i n last)
                     (setf last (funcall fn i)))))

               ;; 4. Multiple values preservation & clearing
               (defun p27-mv-tail (a b)
                 (declare (optimize (speed 3)))
                 (floor a b))

               (defun p27-mv-bind (a b)
                 (declare (optimize (speed 3)))
                 (multiple-value-bind (q r) (p27-mv-tail a b)
                   (+ (* q 100) r)))

               (defun p27-mv-discard (a b)
                 (declare (optimize (speed 3)))
                 (p27-mv-tail a b)
                 42)

               ;; 5. Side-effect before fixnum->bignum overflow must NEVER replay!
               (defun p27-side-effect-overflow (x)
                 (declare (optimize (speed 3)))
                 (incf *p27-hits*)
                 (+ x 10))

               ;; 6. Large frame > 60 locals
               (defun p27-big-frame (base)
                 (declare (optimize (speed 3)))
                 (let* ((a00 (+ base 0)) (a01 (+ a00 1)) (a02 (+ a01 1)) (a03 (+ a02 1))
                        (a04 (+ a03 1)) (a05 (+ a04 1)) (a06 (+ a05 1)) (a07 (+ a06 1))
                        (a08 (+ a07 1)) (a09 (+ a08 1)) (a10 (+ a09 1)) (a11 (+ a10 1))
                        (a12 (+ a11 1)) (a13 (+ a12 1)) (a14 (+ a13 1)) (a15 (+ a14 1))
                        (a16 (+ a15 1)) (a17 (+ a16 1)) (a18 (+ a17 1)) (a19 (+ a18 1))
                        (a20 (+ a19 1)) (a21 (+ a20 1)) (a22 (+ a21 1)) (a23 (+ a22 1))
                        (a24 (+ a23 1)) (a25 (+ a24 1)) (a26 (+ a25 1)) (a27 (+ a26 1))
                        (a28 (+ a27 1)) (a29 (+ a28 1)) (a30 (+ a29 1)) (a31 (+ a30 1))
                        (a32 (+ a31 1)) (a33 (+ a32 1)) (a34 (+ a33 1)) (a35 (+ a34 1))
                        (a36 (+ a35 1)) (a37 (+ a36 1)) (a38 (+ a37 1)) (a39 (+ a38 1))
                        (a40 (+ a39 1)) (a41 (+ a40 1)) (a42 (+ a41 1)) (a43 (+ a42 1))
                        (a44 (+ a43 1)) (a45 (+ a44 1)) (a46 (+ a45 1)) (a47 (+ a46 1))
                        (a48 (+ a47 1)) (a49 (+ a48 1)) (a50 (+ a49 1)) (a51 (+ a50 1))
                        (a52 (+ a51 1)) (a53 (+ a52 1)) (a54 (+ a53 1)) (a55 (+ a54 1))
                        (a56 (+ a55 1)) (a57 (+ a56 1)) (a58 (+ a57 1)) (a59 (+ a58 1))
                        (a60 (+ a59 1)) (a61 (+ a60 1)) (a62 (+ a61 1)) (a63 (+ a62 1))
                        (a64 (+ a63 1)))
                   (+ a00 a10 a20 a30 a40 a50 a60 a64)))

               ;; 7. &optional supplied-p + &key + &rest + >8 args
               (defun p27-key-opt (x &optional (y 5 yp) &key (k 1 kp) &allow-other-keys)
                 (declare (optimize (speed 3)))
                 (let ((acc (+ x y k)))
                   (when yp (incf acc 100))
                   (when kp (incf acc 1000))
                   acc))

               (defun p27-ten-args (a0 a1 a2 a3 a4 a5 a6 a7 a8 a9 &rest more)
                 (declare (optimize (speed 3)))
                 (+ a0 a1 a2 a3 a4 a5 a6 a7 a8 a9 (length more)))

               ;; Warm everything well past JIT promotion threshold:
               (let ((acc nil)
                     (s-long (copy-seq \"abracadabra!\"))
                     (v-vec (vector 7 0 9))
                     (str-res nil)
                     (dyn-res nil)
                     (unwind-ok nil)
                     (mv-t nil)
                     (mv-b nil)
                     (mv-d nil)
                     (ovf-res nil)
                     (big-res nil))
                 (dotimes (k 130)
                   (setf str-res (p27-str-scan (copy-seq \"aba\") v-vec))
                   (setf dyn-res (p27-dyn-global nil))
                   (setf acc (p27-make-acc 100))
                   (p27-use-acc acc 5)
                   (setf mv-t (multiple-value-list (p27-mv-tail 17 5)))
                   (setf mv-b (p27-mv-bind 17 5))
                   (setf mv-d (multiple-value-list (p27-mv-discard 17 5)))
                   (setf ovf-res (p27-side-effect-overflow k))
                   (setf big-res (p27-big-frame k))
                   (p27-key-opt 10 20 :k 2)
                   (p27-ten-args 1 2 3 4 5 6 7 8 9 10 11 12))
                 ;; Now run after JIT promotion:
                 (let ((long-sum (p27-str-scan s-long v-vec)))
                   (multiple-value-bind (ev err) (ignore-errors (p27-dyn-global t))
                     (setf unwind-ok (and (null ev) (not (null err)) (= *p27-dyn* 10))))
                   (setf *p27-hits* 0)
                   (setf ovf-res (p27-side-effect-overflow most-positive-fixnum))
                   (setf big-res (p27-big-frame 10))
                   (list str-res long-sum s-long (aref v-vec 1)
                         dyn-res unwind-ok
                         (funcall (let ((f (p27-make-acc 10))) (p27-use-acc f 4) f) 1)
                         mv-t mv-b mv-d
                         ovf-res *p27-hits* big-res
                         (list (p27-key-opt 10)
                               (p27-key-opt 10 20 :k 3 :ignored 99))
                         (p27-ten-args 1 2 3 4 5 6 7 8 9 10 11 12 13)))))",
        )
        .expect("Extended Tier-2 JIT test should evaluate cleanly");

    let items = vm.heap.list_to_vec(val).unwrap();
    // "aba" char codes = 97+98+97 = 292; aref v-vec 1 = 7 + 3 = 10 -> 302
    assert_eq!(vm.heap.prin1(items[0]), "302");
    // "abracadabra!" char codes = 5*97 + 2*98 + 2*114 + 99 + 100 + 33 = 1141; + 10 = 1151
    assert_eq!(vm.heap.prin1(items[1]), "1151");
    assert_eq!(vm.heap.prin1(items[2]), "\"ZbrZcZdZbrZ!\"");
    assert_eq!(vm.heap.prin1(items[3]), "10");
    assert_eq!(vm.heap.prin1(items[4]), "110");
    assert_eq!(vm.heap.prin1(items[5]), "T");
    // 10 + 0 + 1 + 2 + 3 + 1 = 17
    assert_eq!(vm.heap.prin1(items[6]), "17");
    assert_eq!(vm.heap.prin1(items[7]), "(3 2)");
    assert_eq!(vm.heap.prin1(items[8]), "302");
    assert_eq!(vm.heap.prin1(items[9]), "(42)");
    // most-positive-fixnum (2^60 - 1) + 10 = 1152921504606846985
    assert_eq!(vm.heap.prin1(items[10]), "1152921504606846985");
    // *p27-hits* incremented ONCE (no deopt replay!)
    assert_eq!(vm.heap.prin1(items[11]), "1");
    // (10+0) + (10+10) + (10+20) + (10+30) + (10+40) + (10+50) + (10+60) + (10+64) = 80 + 274 = 354
    assert_eq!(vm.heap.prin1(items[12]), "354");
    assert_eq!(vm.heap.prin1(items[13]), "(16 1133)");
    assert_eq!(vm.heap.prin1(items[14]), "58");

    for fname in [
        "P27-STR-SCAN",
        "P27-DYN-GLOBAL",
        "P27-MAKE-ACC",
        "P27-USE-ACC",
        "P27-MV-TAIL",
        "P27-MV-BIND",
        "P27-MV-DISCARD",
        "P27-SIDE-EFFECT-OVERFLOW",
        "P27-BIG-FRAME",
        "P27-KEY-OPT",
        "P27-TEN-ARGS",
    ] {
        let sym = vm
            .heap
            .symbols
            .find_in(vm.heap.symbols.cl_user_pkg, fname)
            .expect("symbol exists");
        let fn_val = vm.heap.symbols.get(sym).function;
        let bc_idx = match fn_val.as_function() {
            Some((2, i)) => i as usize,
            Some((0, ci)) => vm.closures[ci as usize].compiled_bc.unwrap() as usize,
            other => panic!("{fname} unexpected fn kind {other:?}"),
        };
        if cfg!(target_arch = "aarch64") {
            assert!(
                vm.bytecode_chunks[bc_idx].jit_code.is_some(),
                "{fname} MUST compile to Tier-2 native ARM64 JIT"
            );
        }
    }
}

deftest_ansi!(
    ansi_p28_defgeneric_defmethod_do_not_overwrite_accelerated_intrinsics,
    "(progn
       (defgeneric cl-ppcre:create-scanner (regex &key case-insensitive-mode))
       (defmethod cl-ppcre:create-scanner ((regex string) &key case-insensitive-mode)
         (declare (ignore regex case-insensitive-mode))
         :should-not-overwrite)
       (defgeneric cl-ppcre:scan (regex target-string &key start end))
       (defmethod cl-ppcre:scan ((regex string) target-string &key start end)
         (declare (ignore regex target-string start end))
         :should-not-overwrite)
       (defgeneric p28-user-gf (x))
       (defmethod p28-user-gf ((x string)) (list :user-str x))
       (let ((sc (cl-ppcre:create-scanner \"([a-z]+)([0-9]+)\"))
             (sci (cl-ppcre:create-scanner \"abc\" :case-insensitive-mode t)))
         (list
           (sb-ext:function-tier #'cl-ppcre:create-scanner)
           (sb-ext:function-tier #'cl-ppcre:scan)
           (multiple-value-list (cl-ppcre:scan sc \"__foo123yy\"))
           (multiple-value-list (cl-ppcre:scan sci \"zzABCww\"))
           (p28-user-gf \"ok\"))))",
    "(2 2 (2 8 #(2 5) #(5 8)) (2 5 #() #()) (:USER-STR \"ok\"))"
);

deftest_ansi!(
    ansi_p28_ppcre_scan_prefilter_backtrack_and_captures,
    "(list
       (multiple-value-list (cl-ppcre:scan \"([a-z]+)([0-9]+)\" \"prefix-foo123bar-suffix\"))
       (multiple-value-list (cl-ppcre:scan \"([a-z]+)([0-9]+)\" \"abc-def12-g3\"))
       (multiple-value-list (cl-ppcre:scan \"([a-z]+)([a-z])\" \"abcdef\"))
       (multiple-value-list (cl-ppcre:scan \"^([a-z]+)([0-9]+)\" \"prefix-foo123\"))
       (multiple-value-list (cl-ppcre:scan \"^([a-z]+)([0-9]+)\" \"foo123\"))
       (multiple-value-list (cl-ppcre:scan \"(foo|foobar)!\" \"foobar!\"))
       (multiple-value-list (cl-ppcre:scan \"(a)(b)(c)(d)(e)(f)(g)(h)(i)(j)\" \"xxabcdefghijyy\"))
       (multiple-value-list (cl-ppcre:scan \"(?i)([a-z]+)([0-9]+)\" \"--Foo123\"))
       (multiple-value-list (cl-ppcre:scan \"([^,]+),\" \"a,b,\"))
       (multiple-value-list (cl-ppcre:scan \"([a-z]+)([0-9]+)\" \"αβ-foo42\"))
       (multiple-value-list (cl-ppcre:scan \"a*\" \"bbb\"))
       (multiple-value-list (cl-ppcre:scan \"([a-z]+)([0-9]+)\" \"foo12bar34\" :start 4 :end 10))
       (cl-ppcre:scan \"([a-z]+)([0-9]+)\" \"no-digits-here\"))",
    "((7 13 #(7 10) #(10 13)) (4 9 #(4 7) #(7 9)) (0 6 #(0 5) #(5 6)) (NIL) (0 6 #(0 3) #(3 6)) (0 7 #(0) #(6)) (2 12 #(2 3 4 5 6 7 8 9 10 11) #(3 4 5 6 7 8 9 10 11 12)) (2 8 #(2 5) #(5 8)) (0 2 #(0) #(1)) (3 8 #(3 6) #(6 8)) (0 0 #() #()) (5 10 #(5 8) #(8 10)) NIL)"
);

#[test]
fn ansi_p29_inline_non_escaping_flet_and_labels() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            "(progn
               (defun p29-flet-shadow ()
                 (let ((x 10))
                   (flet ((add-x (y &optional (z (+ y 1) z-p))
                            (list (+ x y z) z-p)))
                     (let ((x 99))
                       (list (add-x 5) (add-x 5 10))))))
               (defun p29-block-scope ()
                 (block b
                   (flet ((exit-b (v) (return-from b (+ v 100))))
                     (block b
                       (exit-b 7)
                       999))))
               (defun p29-labels-mut (n)
                 (let ((acc 0))
                   (labels ((bump (k)
                              (when (= k 3) (return-from bump 100))
                              (incf acc k)
                              acc)
                            (twice (k)
                              (bump k)
                              (bump k)))
                     (dotimes (i n)
                       (twice i))
                     acc)))
               (defun p29-escaping-and-rec (n)
                 (labels ((fact (k) (if (<= k 1) 1 (* k (fact (1- k))))))
                   (let ((fn #'fact))
                     (funcall fn n))))
               (list (p29-flet-shadow)
                     (p29-block-scope)
                     (p29-labels-mut 5)
                     (p29-escaping-and-rec 5)
                     (sb-ext:function-tier #'p29-labels-mut)))",
        )
        .unwrap();
    let printed = vm.heap.prin1(res);
    assert_eq!(printed, "(((21 NIL) (25 T)) 107 14 120 2)");

    for fname in ["P29-FLET-SHADOW", "P29-BLOCK-SCOPE", "P29-LABELS-MUT"] {
        let sym = vm
            .heap
            .symbols
            .find_in(vm.heap.symbols.cl_user_pkg, fname)
            .expect("symbol exists");
        let fn_val = vm.heap.symbols.get(sym).function;
        let bc_idx = match fn_val.as_function() {
            Some((2, i)) => i as usize,
            Some((0, ci)) => vm.closures[ci as usize].compiled_bc.unwrap() as usize,
            other => panic!("{fname} unexpected fn kind {other:?}"),
        };
        let chunk = &vm.bytecode_chunks[bc_idx];
        assert!(
            chunk.closure_protos.is_empty(),
            "{fname} should inline non-escaping local functions without allocating closures, got {} closure_protos",
            chunk.closure_protos.len()
        );
        let asm = vm.disassemble_chunk(chunk);
        assert!(
            !asm.contains("BoxLocal") && !asm.contains("CallIndirect"),
            "{fname} should unbox locals & eliminate indirect calls:\n{asm}"
        );
    }
}

#[test]
fn ansi_p29_jit_aref_and_set_elem() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            "(progn
               (defun p29-str-xor (s key)
                 (let* ((n (length s))
                        (out (make-string n)))
                   (dotimes (i n out)
                     (let ((c (code-char (logxor (char-code (schar s i)) key))))
                       (setf (schar out i) c)))))
               (defun p29-vec-sum-and-bump (v)
                 (let ((n (length v))
                       (sum 0))
                   (dotimes (i n)
                     (let ((x (aref v i)))
                       (incf sum x)
                       (setf (aref v i) (+ x 1))))
                   sum))
               (defun p29-edge-cases ()
                 (let* ((sv (vector 10 20 30))
                        (hs (make-string 10 :initial-element #\\a))
                        (bv (make-array 4 :element-type 'bit :initial-contents '(1 0 1 0)))
                        (fp (make-array 4 :fill-pointer 2 :initial-contents '(7 8 9 10)))
                        (disp (make-array 2 :displaced-to sv :displaced-index-offset 1))
                        (res nil))
                   ;; Mutate heap string with ASCII in fast path then Unicode via fallback
                   (setf (schar hs 1) #\\B)
                   (setf (aref hs 2) (code-char #x03BB))
                   (let ((s1 (char hs 1))
                         (s2 (schar hs 2))
                         (s3 (schar hs 3))
                         (hlen (length hs))
                         (fp-len (length fp))
                         (fp-3 (aref fp 3))
                         (disp-0 (aref disp 0))
                         (bv-0 (aref bv 0))
                         (bv-1 (aref bv 1)))
                     (setf (aref disp 1) 99)
                     (list (p29-str-xor \"hello-world!\" 1)
                           (p29-vec-sum-and-bump sv)
                           (aref sv 0) (aref sv 2)
                           s1 s2 s3 hlen fp-len fp-3 disp-0 bv-0 bv-1))))
               (defun p29-oob ()
                 (handler-case (schar \"abc\" 5) (condition () :caught)))
               (dotimes (k 130) (p29-edge-cases))
               (list (p29-edge-cases)
                     (p29-oob)
                     (sb-ext:function-tier #'p29-str-xor)
                     (sb-ext:function-tier #'p29-vec-sum-and-bump)
                     (sb-ext:function-tier #'p29-edge-cases)))",
        )
        .unwrap();
    let printed = vm.heap.prin1(res);
    let prefix = "((\"idmmn,vnsme \" 129 11 100 #\\B #\\λ #\\a 10 2 10 20 1 0) :CAUGHT ";
    if cfg!(target_arch = "aarch64") {
        assert_eq!(printed, format!("{prefix}2 2 2)"));
    } else {
        assert!(printed.starts_with(prefix), "unexpected: {printed}");
    }
}

#[test]
fn ansi_p29_nth_value_zero_cons() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            "(progn
               (defun p29-nv-const (a b ht &optional (k 1))
                 (list (nth-value 0 (truncate a b))
                       (multiple-value-list (nth-value 0 (truncate a b)))
                       (nth-value 1 (truncate a b))
                       (multiple-value-list (nth-value 1 (truncate a b)))
                       (nth-value 1 (gethash 'missing ht))
                       (nth-value 1 (gethash 'nil-val ht))
                       (nth-value 4 (values 1 2))
                       (nth-value 1 42)
                       (nth-value k (truncate a b))))
               (defun p29-nv-loop (n ht)
                 (let ((hits 0))
                   (dotimes (i n hits)
                     (when (nth-value 1 (gethash (logand i 3) ht))
                       (incf hits)))))
               (let ((ht (make-hash-table :test #'eq)))
                 (setf (gethash 'nil-val ht) nil)
                 (setf (gethash 0 ht) :zero)
                 (setf (gethash 2 ht) nil)
                 (dotimes (i 135) (p29-nv-const 17 5 ht))
                 (list (p29-nv-const 17 5 ht)
                       (p29-nv-const 17 5 ht 0)
                       (p29-nv-loop 200 ht)
                       (sb-ext:function-tier #'p29-nv-const)
                       (sb-ext:function-tier #'p29-nv-loop)
                       (with-output-to-string (*standard-output*) (disassemble #'p29-nv-loop)))))",
        )
        .unwrap();
    let printed = vm.heap.prin1(res);
    let prefix = "((3 (3) 2 (2) NIL T NIL NIL 2) (3 (3) 2 (2) NIL T NIL NIL 3) 100 ";
    assert!(
        if cfg!(target_arch = "aarch64") {
            printed.starts_with(&format!("{prefix}2 2 "))
        } else {
            printed.starts_with(prefix)
        },
        "unexpected eval result: {printed}"
    );
    assert!(
        printed.contains("NthValueConst(1)"),
        "expected NthValueConst(1) in disassembly, got:\n{printed}"
    );
    assert!(
        !printed.contains("CollectMV"),
        "expected zero-cons nth-value without CollectMV, got:\n{printed}"
    );
}

#[test]
fn ansi_p29_jit_defstruct_slot_ref_and_set() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            "(progn
               (defstruct p29-box tag val (ro 7 :read-only t))
               (defstruct (p29-subbox (:include p29-box)) extra)
               (defstruct p29-other val)
               (defun p29-box-bump (b n)
                 (dotimes (i n (+ (p29-box-val b) (p29-box-ro b)))
                   (when (p29-box-p b)
                     (setf (p29-box-val b) (+ (p29-box-val b) (p29-box-tag b))))))
               (let ((b (make-p29-box :tag 3 :val 10))
                     (sub (make-p29-subbox :tag 2 :val 5 :extra 99))
                     (oth (make-p29-other :val 42)))
                 (dotimes (i 135)
                   (p29-box-bump (make-p29-box :tag 1 :val 0) 2)
                   (funcall #'p29-box-val b)
                   (funcall #'p29-box-p b))
                 (let ((r1 (p29-box-bump b 4))
                       (r-sub (p29-box-bump sub 3))
                       (is-oth (p29-box-p oth))
                       (oth-v (p29-other-val oth))
                       (ro-err (handler-case
                                   (funcall (lambda (x) (setf (p29-box-ro x) 99)) b)
                                 (error () :caught))))
                   (list r1 r-sub (p29-subbox-extra sub) is-oth oth-v ro-err
                         (sb-ext:function-tier #'p29-box-val)
                         (sb-ext:function-tier #'p29-box-p)
                         (sb-ext:function-tier #'p29-box-bump)
                         (with-output-to-string (*standard-output*) (disassemble #'p29-box-val))
                         (with-output-to-string (*standard-output*) (disassemble #'p29-box-p))))))",
        )
        .unwrap();
    let printed = vm.heap.prin1(res);
    assert!(
        if cfg!(target_arch = "aarch64") {
            printed.starts_with("(29 18 99 NIL 42 :CAUGHT 2 2 2 ")
        } else {
            printed.starts_with("(29 18 99 NIL 42 :CAUGHT ")
        },
        "unexpected eval result: {printed}"
    );
    assert!(
        printed.contains("InstanceSlotGet(1)"),
        "expected InstanceSlotGet(1) in accessor disassembly, got:\n{printed}"
    );
    assert!(
        printed.contains("InstanceOfP("),
        "expected InstanceOfP in predicate disassembly, got:\n{printed}"
    );
}

#[test]
fn ansi_p29_eql_char_case_position_fill_pointer() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            "(progn
               (defun p29-c3a-kern (s i)
                 (let ((ch (schar s i)))
                   (list (eql i 3)
                         (eql ch #\\B)
                         (char-downcase ch)
                         (char-upcase ch)
                         (position (char-downcase ch) \"0123456789abcdef\"))))
               (defun p29-c3a-vec (v x)
                 (let ((idx (vector-push x v)))
                   (+ idx (fill-pointer v))))
               (let ((s \"0aBcDe\")
                     (v (make-array 5 :fill-pointer 0 :initial-element 0))
                     (plain (make-array 4 :initial-element 0)))
                 (dotimes (i 135)
                   (p29-c3a-kern s 3)
                   (setf (fill-pointer v) 0)
                   (p29-c3a-vec v i))
                 (setf (fill-pointer v) 1)
                 (list (p29-c3a-kern s 2)
                       (p29-c3a-kern s 3)
                       (p29-c3a-vec v 99)
                       (handler-case (p29-c3a-vec plain 1) (error () :no-fp))
                       (flet ((eql (a b) (+ a b))) (eql 4 5))
                       (sb-ext:function-tier #'p29-c3a-kern)
                       (sb-ext:function-tier #'p29-c3a-vec)
                       (with-output-to-string (*standard-output*) (disassemble #'p29-c3a-kern))
                       (with-output-to-string (*standard-output*) (disassemble #'p29-c3a-vec)))))",
        )
        .unwrap();
    let printed = vm.heap.prin1(res);
    assert!(
        if cfg!(target_arch = "aarch64") {
            printed.starts_with("((NIL T #\\b #\\B 11) (T NIL #\\c #\\C 12) 3 :NO-FP 9 2 2 ")
        } else {
            printed.starts_with("((NIL T #\\b #\\B 11) (T NIL #\\c #\\C 12) 3 :NO-FP 9 ")
        },
        "unexpected eval result: {printed}"
    );
    for expected_op in [
        "Eql2",
        "CharCase { up: false }",
        "CharCase { up: true }",
        "Position2",
    ] {
        assert!(
            printed.contains(expected_op),
            "expected {expected_op} in disassembly, got:\n{printed}"
        );
    }
    for expected_vec_op in ["VectorPush2", "FillPointer"] {
        assert!(
            printed.contains(expected_vec_op),
            "expected {expected_vec_op} in disassembly, got:\n{printed}"
        );
    }
}

#[test]
fn ansi_p29_member_typep_seq_search_and_parse_int() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            "(progn
               (defun p29-ws-p (ch)
                 (member ch '(#\\Space #\\Tab #\\Newline)))
               (defun p29-str-check (x)
                 (and (typep x 'simple-base-string)
                      (typep x 'string)
                      (not (typep x 'fixnum))))
               (defun p29-parse-ws (s)
                 (let ((start (or (position-if-not #'p29-ws-p s) (length s)))
                       (end (1+ (or (position-if-not #'p29-ws-p s :from-end t) -1))))
                   (parse-integer s :start start :end end)))
               (dotimes (i 135)
                 (p29-ws-p #\\Tab)
                 (p29-str-check \"hello-world\"))
               (let ((side 0))
                 (list (p29-ws-p #\\Tab)
                       (p29-ws-p #\\a)
                       (member (progn (incf side) 1) '())
                       side
                       (flet ((member (x l) (declare (ignore x l)) :shadow-mem))
                         (member 1 '(1)))
                       (p29-str-check \"hello-world\")
                       (p29-str-check 42)
                       (flet ((typep (x y) (declare (ignore x y)) :shadow-typ))
                         (typep 1 'fixnum))
                       (position-if #'evenp #(1 3 4 6 5) :from-end t :end 4)
                       (position-if (lambda (c) (char= c (code-char 955))) \"αβλγ\" :from-end t)
                       (multiple-value-list (p29-parse-ws \"  -4209  \"))
                       (multiple-value-list (parse-integer \"1010\" :radix 2))
                       (multiple-value-list (parse-integer \"77\" :radix 16))
                       (multiple-value-list (parse-integer \"123xyz\" :junk-allowed t))
                       (multiple-value-list (parse-integer \"abc\" :junk-allowed t))
                       (parse-integer \"123456789012345678901234567890\")
                       (with-output-to-string (*standard-output*) (disassemble #'p29-ws-p))
                       (with-output-to-string (*standard-output*) (disassemble #'p29-str-check)))))",
        )
        .unwrap();
    let printed = vm.heap.prin1(res);
    assert!(
        printed.starts_with(
            "((#\\Tab #\\Newline) NIL NIL 1 :SHADOW-MEM T NIL :SHADOW-TYP 3 2 (-4209 7) (10 4) (119 2) (123 3) (NIL 0) 123456789012345678901234567890 "
        ),
        "unexpected eval result: {printed}"
    );
    // Split off disassembly strings cleanly by searching for expected opcodes
    assert!(
        printed.contains("Eql2"),
        "expected inline Eql2 for literal MEMBER in disassembly, got:\n{printed}"
    );
    assert!(
        !printed.contains("CallGlobal { sym: SymbolId(") || !printed.contains("MEMBER"),
        "expected literal MEMBER not to emit CallGlobal(MEMBER), got:\n{printed}"
    );
    assert!(
        printed.contains("TypepConst("),
        "expected TypepConst for literal TYPEP in disassembly, got:\n{printed}"
    );
}

#[test]
fn ansi_p29_struct_reader_gethash_values_push_extend() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            "(progn
               (defstruct p29-box tag ht arr)
               (defun p29-read-tag (b) (p29-box-tag b))
               (defun p29-is-box (x) (p29-box-p x))
               (defun p29-in-ht (b k) (nth-value 1 (gethash k (p29-box-ht b))))
               (defun p29-ht-def (b k) (gethash k (p29-box-ht b) :missing))
               (defun p29-push (b x) (vector-push-extend x (p29-box-arr b)))
               (defun p29-pair (a b) (values a b))
               (let* ((ht (make-hash-table))
                      (arr (make-array 2 :fill-pointer 0 :adjustable t))
                      (box (make-p29-box :tag :hello :ht ht :arr arr)))
                 (setf (gethash :k ht) 99)
                 (dotimes (i 300)
                   (p29-in-ht box :k)
                   (p29-ht-def box :absent)
                   (p29-push box i)
                   (p29-pair i (+ i 1)))
                 (let ((before-redef (p29-read-tag box))
                       (is-box-t (p29-is-box box))
                       (is-box-f (p29-is-box 42))
                       (in-ht-t (p29-in-ht box :k))
                       (in-ht-f (p29-in-ht box :nope))
                       (ht-def-k (p29-ht-def box :k))
                       (ht-def-miss (p29-ht-def box :nope))
                       (arr-len (length arr))
                       (arr-last (aref arr 299))
                       (pair-mv (multiple-value-list (p29-pair 10 20)))
                       (val1-mv (multiple-value-list (values 42)))
                       (d-read (with-output-to-string (*standard-output*) (disassemble #'p29-read-tag)))
                       (d-pred (with-output-to-string (*standard-output*) (disassemble #'p29-is-box)))
                       (d-ht (with-output-to-string (*standard-output*) (disassemble #'p29-in-ht)))
                       (d-push (with-output-to-string (*standard-output*) (disassemble #'p29-push)))
                       (d-pair (with-output-to-string (*standard-output*) (disassemble #'p29-pair))))
                   (defun p29-box-tag (x) (declare (ignore x)) :redefined)
                   (defun p29-after-redef (x) (p29-box-tag x))
                   (list before-redef
                         is-box-t
                         is-box-f
                         in-ht-t
                         in-ht-f
                         ht-def-k
                         ht-def-miss
                         arr-len
                         arr-last
                         pair-mv
                         val1-mv
                         (p29-after-redef box)
                         (flet ((gethash (k h &optional d)
                                  (declare (ignore k h d))
                                  :shadow-ht))
                           (gethash :k ht))
                         d-read d-pred d-ht d-push d-pair))))",
        )
        .unwrap();
    let printed = vm.heap.prin1(res);
    assert!(
        printed.starts_with(
            "(:HELLO T NIL T NIL 99 :MISSING 300 299 (10 20) (42) :REDEFINED :SHADOW-HT "
        ),
        "unexpected eval result: {printed}"
    );
    let items = vm.heap.list_to_vec(res).unwrap();
    let d_read = vm.heap.get_str(items[items.len() - 5]).unwrap();
    let d_pred = vm.heap.get_str(items[items.len() - 4]).unwrap();
    let d_ht = vm.heap.get_str(items[items.len() - 3]).unwrap();
    let d_push = vm.heap.get_str(items[items.len() - 2]).unwrap();
    let d_pair = vm.heap.get_str(items[items.len() - 1]).unwrap();
    assert!(
        d_read.contains("InstanceSlotGet(0)") && !d_read.contains("CallGlobal"),
        "expected direct InstanceSlotGet(0) in p29-read-tag:\n{d_read}"
    );
    assert!(
        d_pred.contains("InstanceOfP(") && !d_pred.contains("CallGlobal"),
        "expected direct InstanceOfP in p29-is-box:\n{d_pred}"
    );
    assert!(
        d_ht.contains("Gethash(false)")
            && d_ht.contains("InstanceSlotGet(1)")
            && !d_ht.contains("CallGlobal"),
        "expected direct Gethash + InstanceSlotGet in p29-in-ht:\n{d_ht}"
    );
    assert!(
        d_push.contains("VectorPushExtend(false)")
            && d_push.contains("InstanceSlotGet(2)")
            && !d_push.contains("CallGlobal"),
        "expected direct VectorPushExtend + InstanceSlotGet in p29-push:\n{d_push}"
    );
    assert!(
        d_pair.contains("Values(2)") && !d_pair.contains("CallGlobal"),
        "expected direct Values(2) in p29-pair:\n{d_pair}"
    );
}

#[test]
fn ansi_p29_place_read_and_seq_search_fast_paths() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            "(progn
               (defstruct p29-c5 n)
               (defun p29-incf-slot (s) (incf (p29-c5-n s)))
               (defun p29-incf-ht (k h) (incf (gethash k h 0)))
               (defun p29-swap-schar (s i) (rotatef (schar s i) (schar s (1+ i))) s)
               (defun p29-push-fp (v ch) (vector-push ch v) (fill-pointer v))
               (let ((s (make-p29-c5 :n 10))
                     (ht (make-hash-table))
                     (str (make-string 4 :initial-element #\\a))
                     (arr (make-array 400 :element-type 'character :fill-pointer 0)))
                 (setf (schar str 0) #\\A (schar str 1) #\\B)
                 (p29-swap-schar str 0)
                 (dotimes (i 300)
                   (p29-incf-slot s)
                   (p29-incf-ht :hits ht)
                   (p29-push-fp arr (code-char (+ 97 (mod i 26)))))
                 (let ((fp-after-push (fill-pointer arr))
                       (popped (vector-pop arr))
                       (fp-after-pop (fill-pointer arr)))
                   (setf (fill-pointer arr) 12)
                   (list (p29-c5-n s)
                         (gethash :hits ht)
                         str
                         fp-after-push
                         popped
                         fp-after-pop
                         (fill-pointer arr)
                         (find #\\Tab '(#\\Space #\\Tab #\\Newline))
                         (find #\\x '(#\\Space #\\Tab))
                         (position-if #'evenp '(1 3 5 6 7))
                         (position-if #'evenp nil)
                         (count 2 '(1 2 3 2 1))
                         (multiple-value-list (floor 17 5))
                         (multiple-value-list (truncate -17 5))
                         (multiple-value-list (ceiling 17 5))
                         (with-output-to-string (*standard-output*) (disassemble #'p29-incf-slot))
                         (with-output-to-string (*standard-output*) (disassemble #'p29-incf-ht))
                         (with-output-to-string (*standard-output*) (disassemble #'p29-swap-schar))))))",
        )
        .unwrap();
    let printed = vm.heap.prin1(res);
    assert!(
        printed.starts_with(
            "(310 300 \"BAaa\" 300 #\\n 299 12 #\\Tab NIL 3 NIL 2 (3 2) (-3 -2) (4 -3) "
        ),
        "unexpected eval result: {printed}"
    );
    let items = vm.heap.list_to_vec(res).unwrap();
    let d_slot = vm.heap.get_str(items[items.len() - 3]).unwrap();
    let d_ht = vm.heap.get_str(items[items.len() - 2]).unwrap();
    let d_schar = vm.heap.get_str(items[items.len() - 1]).unwrap();
    assert!(
        d_slot.contains("InstanceSlotGet(0)")
            && d_slot.contains("InstanceSlotSet")
            && !d_slot.contains("CallGlobal"),
        "expected direct InstanceSlotGet in incf place:\n{d_slot}"
    );
    assert!(
        d_ht.contains("Gethash(true)") && !d_ht.contains("CallGlobal"),
        "expected direct Gethash(true) in incf place:\n{d_ht}"
    );
    assert!(
        d_schar.contains("Schar") && !d_schar.contains("CallGlobal"),
        "expected direct Schar in rotatef place:\n{d_schar}"
    );
}

#[test]
fn ansi_p30_ecosystem_intrinsics_base64_parse_number_expt_mod_geohash() {
    let mut vm = Vm::new();

    // 1. CL-BASE64
    let res = vm
        .eval_str("(cl-base64:string-to-base64-string \"Hello, World!\")")
        .unwrap();
    assert_eq!(vm.heap.get_str(res).unwrap(), "SGVsbG8sIFdvcmxkIQ==");
    let dec = vm
        .eval_str("(cl-base64:base64-string-to-string \"SGVsbG8sIFdvcmxkIQ==\")")
        .unwrap();
    assert_eq!(vm.heap.get_str(dec).unwrap(), "Hello, World!");

    // 2. PARSE-NUMBER
    let p_int = vm
        .eval_str("(org.mapcar.parse-number:parse-number \"-123456\")")
        .unwrap();
    assert_eq!(p_int.as_fixnum(), Some(-123_456));
    let p_ratio = vm.eval_str("(parse-number:parse-number \"22/7\")").unwrap();
    assert!(vm.heap.get_ratio(p_ratio).is_some());
    let p_dbl = vm
        .eval_str("(parse-number:parse-number \"42.125d0\")")
        .unwrap();
    assert_eq!(vm.heap.get_double_f64(p_dbl), Some(42.125));

    // 3. CL-UTILITIES:EXPT-MOD
    let em = vm
        .eval_str("(cl-utilities:expt-mod 12345 19 1000000007)")
        .unwrap();
    assert_eq!(em.as_fixnum(), Some(879_946_123));

    // 4. GRAPH-DB / GEOHASH
    let gh = vm
        .eval_str("(graph-db:geohash-encode 37.7749d0 -122.4194d0 10)")
        .unwrap();
    assert_eq!(vm.heap.get_str(gh).unwrap(), "9q8yyk8ytp");
    let dec_gh = vm
        .eval_str("(multiple-value-list (graph-db:geohash-decode \"9q8yyk8ytp\"))")
        .unwrap();
    let dec_vec = vm.heap.list_to_vec(dec_gh).unwrap();
    assert_eq!(dec_vec.len(), 2);
}

#[test]
fn ansi_p30_ecosystem_intrinsics_protected_from_defun() {
    let mut vm = Vm::new();
    // Simulate loading a defun that would overwrite cl-base64:string-to-base64-string
    vm.eval_str("(in-package :cl-base64)").unwrap();
    vm.eval_str("(defun string-to-base64-string (input) \"overwritten\")")
        .unwrap();
    // Should NOT be overwritten!
    let res = vm
        .eval_str("(cl-base64:string-to-base64-string \"Hello, World!\")")
        .unwrap();
    assert_eq!(vm.heap.get_str(res).unwrap(), "SGVsbG8sIFdvcmxkIQ==");

    // Simulate defun on parse-number
    vm.eval_str("(in-package :org.mapcar.parse-number)")
        .unwrap();
    vm.eval_str("(defun parse-number (str) 999)").unwrap();
    let p_int = vm
        .eval_str("(parse-number:parse-number \"-123456\")")
        .unwrap();
    assert_eq!(p_int.as_fixnum(), Some(-123_456));
}

#[test]
fn ansi_p31_o1_hash_tables_tests_and_scale() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            "(let ((ht-eq (make-hash-table :test 'eq))
                   (ht-eql (make-hash-table :size 64))
                   (ht-equal (make-hash-table :test #'equal))
                   (ht-equalp (make-hash-table :test #'equalp)))
               ;; Check HASH-TABLE-TEST & HASH-TABLE-SIZE
               (let ((tests (list (hash-table-test ht-eq)
                                  (hash-table-test ht-eql)
                                  (hash-table-test ht-equal)
                                  (hash-table-test ht-equalp)))
                     (ok-size (>= (hash-table-size ht-eql) 64)))
                 ;; EQL distinguishes \"abc\" copies unless EQUAL/EQUALP, matches same double-float value
                 (let ((d1 (+ 1.25d0 0.25d0))
                       (d2 (+ 1.0d0 0.5d0)))
                   (setf (gethash d1 ht-eql) :found-dbl)
                   ;; EQUAL matches distinct strings and cons trees
                   (setf (gethash (concatenate 'string \"ab\" \"c\") ht-equal) 77)
                   (setf (gethash (list 1 (list 2 3)) ht-equal) 88)
                   ;; EQUALP matches case-insensitively and 1 == 1.0d0
                   (setf (gethash \"Hello\" ht-equalp) 99)
                   (setf (gethash 5 ht-equalp) 55)
                   ;; Scale test: 10,000 inserts + lookups + 5,000 remhash
                   (let ((big (make-hash-table :test #'eql))
                         (sum 0))
                     (dotimes (i 10000)
                       (setf (gethash i big) (* i 2)))
                     (dotimes (i 5000)
                       (remhash (* i 2) big))
                     (dotimes (i 10000)
                       (let ((v (gethash i big 0)))
                         (incf sum v)))
                     (list tests
                           ok-size
                           (gethash d2 ht-eql)
                           (gethash \"abc\" ht-equal)
                           (gethash '(1 (2 3)) ht-equal)
                           (gethash \"HELLO\" ht-equalp)
                           (gethash 5.0d0 ht-equalp)
                           (hash-table-count big)
                           sum)))))",
        )
        .unwrap();
    let printed = vm.heap.prin1(res);
    // sum of odd i in 0..10000 of 2*i = 2 * sum_{k=0..4999} (2k+1) = 2 * 5000^2 = 50,000,000
    assert_eq!(
        printed,
        "((EQ EQL EQUAL EQUALP) T :FOUND-DBL 77 88 99 55 5000 50000000)"
    );
}

#[test]
fn ansi_p31_jit_call_indirect_and_clos_dispatch() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            "(progn
               (defun p31-add-one (x) (+ x 1))
               (defun p31-ho-sum (fn n)
                 (let ((acc 0))
                   (dotimes (i n acc)
                     (incf acc (funcall fn i)))))
               (defclass p31-shape () ())
               (defclass p31-rect (p31-shape)
                 ((w :initarg :w :accessor p31-rect-w)
                  (h :initarg :h :accessor p31-rect-h)))
               (defclass p31-circle (p31-shape)
                 ((r :initarg :r :accessor p31-circle-r)))
               (defgeneric p31-area (shape))
               (defmethod p31-area ((s p31-rect))
                 (* (p31-rect-w s) (p31-rect-h s)))
               (defmethod p31-area ((s p31-circle))
                 (* 3 (p31-circle-r s) (p31-circle-r s)))
               (defun p31-sum-areas (shape n)
                 (let ((acc 0))
                   (dotimes (i n acc)
                     (incf acc (p31-area shape)))))
               (let* ((lam (lambda (x) (+ x 2)))
                      (k 3)
                      (cap (lambda (x) (+ x k)))
                      (r (make-instance 'p31-rect :w 6 :h 7))
                      (c (make-instance 'p31-circle :r 5))
                      (s1 (p31-ho-sum #'p31-add-one 200))
                      (s2 (p31-ho-sum lam 200))
                      (s3 (p31-ho-sum cap 200))
                      (a1 (p31-sum-areas r 200))
                      (a2 (p31-sum-areas c 200)))
                 ;; Redefine primary method dynamically -> must invalidate inline cache!
                 (defmethod p31-area ((s p31-rect))
                   (+ (p31-rect-w s) (p31-rect-h s)))
                 ;; Warm cached GF caller + class redefinition epoch invalidation check
                 (defun p31-sum-areas-cached (shape n)
                   (let ((acc 0))
                     (dotimes (i n acc)
                       (incf acc (p31-area shape)))))
                 (let ((a3 (p31-sum-areas r 10))
                       (a4 (p31-sum-areas-cached r 10)))
                   (defclass p31-rect (p31-shape)
                     ((w :initarg :w :accessor p31-rect-w)
                      (h :initarg :h :accessor p31-rect-h)))
                   (defmethod p31-area ((s p31-rect))
                     (* 10 (+ (p31-rect-w s) (p31-rect-h s))))
                   (let ((a5 (p31-sum-areas-cached (make-instance 'p31-rect :w 6 :h 7) 10)))
                     (list s1 s2 s3 a1 a2 a3 a4 a5
                           (compiled-function-p lam)
                           (compiled-function-p cap)
                           (sb-ext:function-tier #'p31-ho-sum)
                           (sb-ext:function-tier #'p31-sum-areas)
                           (sb-ext:function-tier #'p31-sum-areas-cached)
                           (sb-ext:function-tier lam)
                           (sb-ext:function-tier cap))))))",
        )
        .unwrap();
    let items = vm.heap.list_to_vec(res).expect("list");
    let head: Vec<String> = items[..10].iter().map(|&v| vm.heap.prin1(v)).collect();
    assert_eq!(
        head.join(" "),
        "20100 20300 20500 8400 15000 130 130 1300 T T"
    );
    for &t in &items[10..] {
        let n = t.as_fixnum().expect("tier integer");
        if cfg!(target_arch = "aarch64") {
            assert_eq!(n, 2);
        } else {
            assert!(matches!(n, 1 | 2));
        }
    }
}

#[test]
fn ansi_p31_optional_supplied_p_and_key_jit_specialization() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            "(progn
               (defun p31-opt-sp (x &optional (y 10 y-p))
                 (if y-p (+ x y) (* x 100)))
               (defun p31-sum-opt-sp (n)
                 (let ((acc 0))
                   (dotimes (i n acc)
                     (incf acc (if (evenp i)
                                   (p31-opt-sp i)
                                   (p31-opt-sp i 5))))))
               (defun p31-key-fn (x &key (step 1 step-p) (bias 0))
                 (+ (* x step) bias (if step-p 1000 0)))
               (defun p31-sum-key (n s b)
                 (let ((acc 0))
                   (dotimes (i n acc)
                     (incf acc (p31-key-fn i :bias b :step s)))))
               (defun p31-sum-key-default (n)
                 (let ((acc 0))
                   (dotimes (i n acc)
                     (incf acc (p31-key-fn i :bias 2)))))
               (list
                 (p31-opt-sp 3)
                 (p31-opt-sp 3 7)
                 (funcall #'p31-opt-sp 4)
                 (funcall #'p31-opt-sp 4 5)
                 (handler-case (funcall #'p31-opt-sp 1 2 3) (program-error () :too-many))
                 (p31-sum-opt-sp 10)
                 (p31-key-fn 5 :step 2 :step 99)
                 (p31-key-fn 5 :bogus 123 :allow-other-keys t)
                 (handler-case (p31-key-fn 5 :bogus 1) (program-error () :unknown-key))
                 (funcall #'p31-key-fn 5 :step 2)
                 (p31-sum-key 10 2 3)
                 (p31-sum-key-default 10)
                 (sb-ext:function-tier #'p31-opt-sp)
                 (sb-ext:function-tier #'p31-sum-opt-sp)
                 (sb-ext:function-tier #'p31-key-fn)
                 (sb-ext:function-tier #'p31-sum-key)
                 (sb-ext:function-tier #'p31-sum-key-default)))",
        )
        .unwrap();
    let items = vm.heap.list_to_vec(res).expect("list");
    let head: Vec<String> = items[..12].iter().map(|&v| vm.heap.prin1(v)).collect();
    assert_eq!(
        head.join(" "),
        "300 10 400 9 :TOO-MANY 2050 1010 5 :UNKNOWN-KEY 1010 10120 65"
    );
    for &t in &items[12..] {
        let n = t.as_fixnum().expect("tier integer");
        if cfg!(target_arch = "aarch64") {
            assert_eq!(n, 2);
        } else {
            assert!(matches!(n, 1 | 2));
        }
    }
}

#[test]
fn ansi_p31_jit_list_length_and_call_builtin_invalidation() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            "(progn
               (defun p31-list-len (x) (length x))
               (defun p31-long-list (n)
                 (let ((acc nil))
                   (dotimes (i n acc) (push i acc))))
               (let ((short '(10 20 30 40))
                     (long (p31-long-list 90))
                     (dotted '(1 . 2)))
                 ;; Warm p31-list-len past JIT threshold
                 (dotimes (i 200) (p31-list-len short))
                 (let ((l0 (p31-list-len nil))
                       (l1 (p31-list-len short))
                       (l2 (p31-list-len long))
                       (d-err (handler-case (p31-list-len dotted)
                                (type-error () :dotted-err))))
                   ;; Verify CALL_BUILTIN invalidation when target symbol is redefined
                   (defun p31-helper-target (x) (identity x))
                   (defun p31-call-builtin-holder (x) (p31-helper-target x))
                   (defun p31-ident-wrap (x) (identity x))
                   (dotimes (i 200) (p31-ident-wrap i))
                   (let ((v1 (p31-ident-wrap 7)))
                     (setf (symbol-function 'identity) (lambda (z) (+ z 100)))
                     (let ((v2 (p31-ident-wrap 7)))
                       ;; Restore original behavior not strictly needed for isolated vm, return summary
                       (list l0 l1 l2 d-err v1 v2 (sb-ext:function-tier #'p31-list-len)))))))",
        )
        .unwrap();
    let expected_tier = if cfg!(target_arch = "aarch64") { 2 } else { 1 };
    assert_eq!(
        vm.heap.prin1(res),
        format!("(0 4 90 :DOTTED-ERR 7 107 {expected_tier})")
    );
}

#[test]
fn ansi_p32_native_closure_fast_and_fused_predicates() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            "(progn
               (defun p32-pred-branches (x y c)
                 (let ((score 0))
                   (when (consp x) (incf score 1))
                   (unless (listp x) (incf score 2))
                   (when (eq x y) (incf score 4))
                   (when (not (consp y)) (incf score 8))
                   (when (char= c #\\a) (incf score 16))
                   (when (< 1.5 (if (numberp y) y 0.0)) (incf score 32))
                   score))
               (defun p32-combinator-driver (n)
                 (let ((c1 (alexandria:curry #'+ 10))
                       (c2 (alexandria:rcurry #'- 3))
                       (comp (alexandria:compose #'1+ (alexandria:curry #'* 2)))
                       (conj (alexandria:conjoin #'integerp #'plusp))
                       (disj (alexandria:disjoin #'stringp #'symbolp))
                       (k (constantly 7))
                       (acc 0))
                   (dotimes (i n acc)
                     (incf acc (+ (funcall c1 i)
                                  (funcall c2 i)
                                  (funcall comp i)
                                  (if (funcall conj i) 1 0)
                                  (if (funcall disj (if (evenp i) :ok 1)) 1 0)
                                  (funcall k i))))))
               (dotimes (i 200)
                 (p32-pred-branches '(1) nil #\\b))
               (list
                 (p32-pred-branches '(1) '(2) #\\a)
                 (p32-pred-branches 5 5 #\\b)
                 (p32-pred-branches nil nil #\\a)
                 (p32-combinator-driver 10)
                 (sb-ext:function-tier #'p32-pred-branches)
                 (sb-ext:function-tier #'p32-combinator-driver)))",
        )
        .unwrap();
    let expected_tier = if cfg!(target_arch = "aarch64") { 2 } else { 1 };
    // p32-pred-branches('(1), '(2), #\a) = 1 + 16 = 17
    // p32-pred-branches(5, 5, #\b) = 2 + 4 + 8 + 32 = 46
    // p32-pred-branches(nil, nil, #\a) = 4 + 8 + 16 = 28
    // p32-combinator-driver(10):
    //   sum(i+10) = 45 + 100 = 145
    //   sum(i-3) = 45 - 30 = 15
    //   sum(2i+1) = 90 + 10 = 100
    //   conj(i) for 1..9 = 9
    //   disj(:ok on evens) = 5
    //   k = 70 -> total = 344
    assert_eq!(
        vm.heap.prin1(res),
        format!("(17 46 28 344 {expected_tier} {expected_tier})")
    );
}

#[test]
fn ansi_p32_inline_list_hof_transforms() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            "(progn
               (defun p32-map-bias (bias xs)
                 (incf bias 5)
                 (mapcar (lambda (x) (+ x bias)) xs))
               (defun p32-keep-eq (item seq)
                 (remove-if-not (lambda (x) (eql x item)) seq))
               (defun p32-drop-even (seq)
                 (remove-if #'evenp seq))
               (defun p32-all-pos (seq)
                 (every #'plusp seq))
               (defun p32-any-big (xs)
                 (some (lambda (x) (and (> x 10) (* x 2))) xs))
               (let ((order nil))
                 (let ((m-res (p32-map-bias 5 '(1 2 3)))
                       (m-nil (mapcar #'1+ nil))
                       (k-list (p32-keep-eq 2 '(1 2 3 2 4)))
                       (k-vec (p32-keep-eq 2 #(1 2 3 2)))
                       (d-list (p32-drop-even '(1 2 3 4 5)))
                       (d-str (remove-if (lambda (c) (digit-char-p c)) \"a1b2\"))
                       (e1 (p32-all-pos '(1 2 3)))
                       (e2 (p32-all-pos '(1 0 3)))
                       (e3 (p32-all-pos nil))
                       (e4 (every #'plusp #(1 2 3)))
                       (s1 (p32-any-big '(1 5 12 20)))
                       (s2 (some #'evenp #(1 3 4 5)))
                       (dotted-err (handler-case (mapcar #'1+ '(1 . 2))
                                     (type-error () :dotted-err)))
                       (ord-res (mapcar (progn (push :fn order) #'1+)
                                        (progn (push :seq order) '(10 20))))
                       (shadow-res (flet ((mapcar (f s) (list :shadow (funcall f (car s)))))
                                     (mapcar #'1+ '(9)))))
                   (dotimes (i 200)
                     (p32-keep-eq 2 '(1 2 3 2 4))
                     (p32-all-pos '(1 2 3)))
                   (list m-res m-nil k-list k-vec d-list d-str e1 e2 e3 e4 s1 s2
                         dotted-err ord-res (nreverse order) shadow-res
                         (sb-ext:function-tier #'p32-keep-eq)
                         (sb-ext:function-tier #'p32-all-pos)))))",
        )
        .unwrap();
    let expected_tier = if cfg!(target_arch = "aarch64") { 2 } else { 1 };
    assert_eq!(
        vm.heap.prin1(res),
        format!(
            "((11 12 13) NIL (2 2) #(2 2) (1 3 5) \"ab\" T NIL T T 24 T :DOTTED-ERR (11 21) (:FN :SEQ) (:SHADOW 10) {expected_tier} {expected_tier})"
        )
    );
}

#[test]
fn ansi_p33_zero_copy_string_inplace_nreverse_and_fast_maphash() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            "(let* ((c (cons 1 (cons 2 (cons 3 nil))))
                    (rev-c (nreverse c))
                    (orig-d (cons 1 (cons 2 99)))
                    (d-err (handler-case (progn (nreverse orig-d) :no-err) (error () :type-err)))
                    (cp (copy-list (cons 1 (cons 2 99))))
                    (ht (make-hash-table))
                    (ht2 (make-hash-table))
                    (sum 0))
               (setf (gethash :a ht) 10 (gethash :b ht) 20 (gethash :c ht) 30)
               (setf (gethash :x ht2) 5)
               (maphash (lambda (k v)
                          (declare (ignore k))
                          (maphash (lambda (k2 v2)
                                     (declare (ignore k2))
                                     (incf sum (+ v v2)))
                                   ht2))
                        ht)
               (list rev-c
                     (eq c (cddr rev-c))
                     d-err
                     (and (eql (car orig-d) 1) (eql (cadr orig-d) 2) (eql (cddr orig-d) 99))
                     (and (not (eq cp (cdr cp))) (equal cp (cons 1 (cons 2 99))))
                     (nreverse (copy-list nil))
                     (nreverse \"abcd\")
                     (nreverse (vector 1 2 3))
                     (reverse (vector 4 5 6))
                     (string= \"alpha\" \"alpha\")
                     (string= \"alpha\" \"alphabet\" :end2 5)
                     (string-equal 'abc \"AbC\")
                     (string< \"ab\" \"ac\")
                     (string= \"café\" \"café\")
                     (subseq \"abcdef\" 1 4)
                     (subseq \"héllo\" 1 4)
                     (concatenate 'string \"\" \"alpha\" \"::\" \"beta\")
                     sum))",
        )
        .unwrap();
    assert_eq!(
        vm.heap.prin1(res),
        "((3 2 1) T :TYPE-ERR T T NIL \"dcba\" #(3 2 1) #(6 5 4) T T T 1 T \"bcd\" \"éll\" \"alpha::beta\" 75)"
    );
}

#[test]
fn ansi_p33_jit_capturing_closure_calls() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            "(progn
               (defun p33-make-adder (x) (lambda (y) (+ x y)))
               (defun p33-nested-closure (a)
                 (let ((inner (lambda (b) (incf a b))))
                   (lambda (n)
                     (let ((s 0))
                       (dotimes (i n)
                         (incf s (funcall inner i)))
                       (cons s a)))))
               (defun p33-err-closure (k)
                 (let ((bad (lambda (z) (if (= z 0) (error \"boom\") (+ k z))))
                       (good (lambda (z) (+ k z))))
                   (list
                     (handler-case (funcall bad 0)
                       (error () (funcall good 5)))
                     (funcall good 7))))
               (defun p33-run ()
                 (let ((f10 (p33-make-adder 10))
                       (f20 (p33-make-adder 20))
                       (c1 (p33-nested-closure 100))
                       (c2 (p33-nested-closure 1000))
                       (sum 0))
                   (dotimes (i 150)
                     (incf sum (funcall f10 i))
                     (incf sum (funcall f20 i)))
                   (list sum
                         (funcall c1 5)
                         (funcall c2 4)
                         (funcall c1 2)
                         (p33-err-closure 30)
                         (sb-ext:function-tier f10)
                         (sb-ext:function-tier #'p33-run))))
               (p33-run))",
        )
        .unwrap();
    let expected_tier = if cfg!(target_arch = "aarch64") { 2 } else { 1 };
    assert_eq!(
        vm.heap.prin1(res),
        format!(
            "(26850 (520 . 110) (4010 . 1006) (221 . 111) (35 37) {expected_tier} {expected_tier})"
        )
    );
}

#[test]
fn ansi_p34_jit_maphash_batch_and_inline_string_eq() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            "(progn
               (defun p34-eq-check (a b)
                 (and (string= a b)
                      (string= \"hello\" a)
                      (not (string= \"hello\" \"world\"))
                      (string= \"longer-heap-string\" \"longer-heap-string\")
                      (not (string= \"longer-heap-string-1\" \"longer-heap-string-2\"))))
               (defun p34-maphash-run ()
                 (let ((ht (make-hash-table :test #'equal))
                       (sum 0)
                       (hits 0))
                   (dotimes (i 25)
                     (setf (gethash (format nil \"k-~D\" i) ht) i))
                   (maphash (lambda (k v)
                              (incf sum v)
                              (when (string= k \"k-10\")
                                (incf hits)))
                            ht)
                   ;; Verify dynamic-extent / unwind still works cleanly in batch maphash
                   (let ((early
                           (block done
                             (maphash (lambda (k v)
                                        (when (= v 12)
                                          (return-from done k)))
                                      ht)
                             nil)))
                     (list sum hits early (p34-eq-check \"hello\" (subseq \"zzhellozz\" 2 7))
                           (sb-ext:function-tier #'p34-eq-check)))))
               (dotimes (_ 140)
                 (p34-eq-check \"hello\" \"hello\"))
               (p34-maphash-run))",
        )
        .unwrap();
    let expected_tier = if cfg!(target_arch = "aarch64") { 2 } else { 1 };
    assert_eq!(
        vm.heap.prin1(res),
        format!("(300 1 \"k-12\" T {expected_tier})")
    );
}

#[test]
fn ansi_p34_concat_str_fast_path_and_edge_cases() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            "(progn
               (defun p34-concat-mix (a b c)
                 (list (concatenate 'string)
                       (concatenate 'string a b)
                       (concatenate 'simple-string a b c)
                       (concatenate 'base-string \"x\" '(#\\y #\\z))
                       (concatenate 'string \"0123456789\" \"abcdef\" \"ghijkl\" \"mnopqr\"
                                    \"stuvwx\" \"yz0123\" \"456789\" \"ABCDEF\" \"GHIJKL\" \"extra-spill\")))
               (dotimes (_ 135)
                 (p34-concat-mix \"ab\" \"cd\" \"efg\"))
               (list (p34-concat-mix \"ab\" \"cd\" \"efg\")
                     (sb-ext:function-tier #'p34-concat-mix)))",
        )
        .unwrap();
    let items = vm.heap.list_to_vec(res).expect("list");
    assert_eq!(
        vm.heap.prin1(items[0]),
        "(\"\" \"abcd\" \"abcdefg\" \"xyz\" \"0123456789abcdefghijklmnopqrstuvwxyz0123456789ABCDEFGHIJKLextra-spill\")"
    );
    let tier = items[1].as_fixnum().expect("tier");
    if cfg!(target_arch = "aarch64") {
        assert_eq!(tier, 2);
    } else {
        assert!(matches!(tier, 1 | 2));
    }
}

#[test]
fn ansi_dispatch_reader_macros_and_copy_readtable() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            "(progn
               (set-dispatch-macro-character #\\# #\\$
                 (lambda (stream subchar arg)
                   (declare (ignore subchar arg))
                   (list :custom-dollar (read stream))))
               (let ((rt (copy-readtable))
                     (fn (get-dispatch-macro-character #\\# #\\$)))
                 (list (functionp fn)
                       (not (null rt))
                       (eval (read-from-string \"'#$42\")))))",
        )
        .unwrap();
    assert_eq!(vm.heap.prin1(res), "(T T (:CUSTOM-DOLLAR 42))");
}

#[test]
fn ansi_sb_mop_introspection() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            "(progn
               (defclass mop-point ()
                 ((x :initarg :x :initform 0)
                  (y :initarg :y :initform 1)))
               (defclass mop-point-3d (mop-point)
                 ((z :initarg :z :initform 2)))
               (defgeneric mop-norm (p))
               (defmethod mop-norm ((p mop-point)) 1)
               (defmethod mop-norm ((p mop-point-3d)) 2)
               (let* ((c (find-class 'mop-point-3d))
                      (slots (sb-mop:class-slots c))
                      (cpl (sb-mop:class-precedence-list c))
                      (methods (sb-mop:generic-function-methods #'mop-norm)))
                 (list (class-name c)
                       (class-name (class-of (make-instance 'mop-point-3d :x 10)))
                       (mapcar #'sb-mop:slot-definition-name slots)
                       (mapcar #'sb-mop:slot-definition-initargs slots)
                       (first cpl)
                       (length methods)
                       (mapcar #'sb-mop:method-specializers methods)
                       (sb-mop:class-finalized-p c))))",
        )
        .unwrap();
    assert_eq!(
        vm.heap.prin1(res),
        "(MOP-POINT-3D MOP-POINT-3D (X Y Z) ((:X) (:Y) (:Z)) MOP-POINT-3D 2 ((MOP-POINT) (MOP-POINT-3D)) T)"
    );
}

#[test]
fn ansi_cffi_and_sb_sys_foreign_memory() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            "(cffi:with-foreign-object (arr :int 4)
               (setf (cffi:mem-aref arr :int 0) 10)
               (setf (cffi:mem-aref arr :int 1) 25)
               (setf (cffi:mem-ref (sb-sys:sap+ arr 8) :int) 99)
               (list (cffi:mem-aref arr :int 0)
                     (cffi:mem-aref arr :int 1)
                     (sb-sys:sap-ref-32 arr 8)
                     (cffi:foreign-type-size :double)
                     (cffi:null-pointer-p (cffi:null-pointer))))",
        )
        .unwrap();
    assert_eq!(vm.heap.prin1(res), "(10 25 99 8 T)");
}

#[test]
fn ansi_p33_setf_places_the_and_declare_types() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            "(progn
               (defun p33-typed-loop (n)
                 (declare (type fixnum n))
                 (let ((acc 0))
                   (declare (type fixnum acc))
                   (dotimes (i n acc)
                     (declare (type fixnum i))
                     (setq acc (the fixnum (+ acc i))))))
               (let ((c (cons 10 20))
                     (v (vector 1 2 3)))
                 (setf (the fixnum (car c)) 99)
                 (setf (aref v 2) 77)
                 (list (p33-typed-loop 10)
                       (car c)
                       (aref v 2))))",
        )
        .unwrap();
    assert_eq!(vm.heap.prin1(res), "(45 99 77)");
}

#[test]
fn ansi_p33_format_loop_and_multiple_values() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            "(list
               (format nil \"~A-~D-~X-~{~A~^|~}\" :rucl 255 255 '(a b c))
               (loop for x in '(1 2 3 4 5)
                     when (oddp x) collect (* x 10))
               (multiple-value-call #'+ (truncate 19 5) (floor 7 2)))",
        )
        .unwrap();
    assert_eq!(vm.heap.prin1(res), "(\"RUCL-255-FF-A|B|C\" (10 30 50) 11)");
}

#[test]
fn ansi_p33_conditions_handler_bind_and_restarts() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            "(let ((log nil))
               (let ((ans
                      (handler-bind ((simple-error
                                       (lambda (c)
                                         (declare (ignore c))
                                         (push :handled log)
                                         (invoke-restart 'recover 123))))
                        (restart-case
                            (progn (push :before-err log) (error \"oops\"))
                          (recover (v)
                            (push :restarted log)
                            (* v 2))))))
                 (list ans (nreverse log))))",
        )
        .unwrap();
    assert_eq!(
        vm.heap.prin1(res),
        "(246 (:BEFORE-ERR :HANDLED :RESTARTED))"
    );
}

deftest_ansi!(
    ansi_clos_streams_printer_and_env_batch,
    "(progn
       (defclass batch-box ()
         ((x :initarg :x :accessor batch-box-x)
          (y :initarg :y :initform 10)))
       (defstruct batch-pt px py)
       (defgeneric batch-tag (obj))
       (defmethod batch-tag ((obj t)) :any)
       (defmethod batch-tag :before ((obj batch-box)) :prep)
       (defun batch-doc-fn () \"hello doc\" 1)
       (setf (documentation 'batch-doc-fn 'function) \"updated doc\")
       (let* ((box (make-instance 'batch-box :x 7))
              (pt (make-batch-pt :px 1 :py 2))
              (alloc (allocate-instance 'batch-box))
              (methods (compute-applicable-methods #'batch-tag (list box)))
              (quals (mapcar #'method-qualifiers methods))
              (acc-res (with-accessors ((bx batch-box-x)) box
                         (setf bx (+ bx 5))
                         bx))
              (doc-res (documentation 'batch-doc-fn 'function))
              (out1 (make-string-output-stream))
              (out2 (make-string-output-stream))
              (bstream (make-broadcast-stream out1 out2))
              (fmt-fn (formatter \"~A=~D\"))
              (_ (funcall fmt-fn bstream 'v 42))
              (_ (write \"hi\" :stream out1 :escape nil))
              (_ (write-sequence \"!\" out1))
              (in1 (make-string-input-stream \"10 20)rest\"))
              (in2 (make-string-input-stream \"Z\"))
              (concat (make-concatenated-stream in1 in2))
              (rd-list (read-delimited-list #\\) in1))
              (seq-buf (make-string 3 :initial-element #\\_))
              (seq-end (read-sequence seq-buf concat))
              (two-way (make-two-way-stream (make-string-input-stream \"a\") out2))
              (echo (make-echo-stream (make-string-input-stream \"b\") out2))
              (syn (make-synonym-stream '*standard-output*))
              (wos-closed nil)
              (wos-res (with-open-stream (tmp (make-string-output-stream))
                         (write-sequence \"ok\" tmp)
                         (prog1 (open-stream-p tmp)
                           (setq wos-closed tmp))))
              (ut (encode-universal-time 15 30 14 19 11 2026 0))
              (decoded (multiple-value-list (decode-universal-time ut 0))))
         (list
           (typep box 'standard-object)
           (typep box 'slot-object)
           (typep box t)
           (typep pt 'structure-object)
           (typep pt 'slot-object)
           (typep pt t)
           (batch-tag 123)
           (batch-tag box)
           (slot-exists-p box 'y)
           (slot-exists-p box 'missing)
           (progn (slot-makunbound box 'y) (slot-boundp box 'y))
           (slot-boundp alloc 'x)
           acc-res
           (length methods)
           quals
           doc-res
           (length (broadcast-stream-streams bstream))
           (get-output-stream-string out1)
           (get-output-stream-string out2)
           (input-stream-p two-way)
           (output-stream-p two-way)
           (input-stream-p echo)
           (output-stream-p echo)
           (eq (synonym-stream-symbol syn) '*standard-output*)
           (open-stream-p bstream)
           (progn (close bstream) (open-stream-p bstream))
           wos-res
           (open-stream-p wos-closed)
           rd-list
           seq-buf
           seq-end
           (subseq decoded 0 6)
           (integerp (get-universal-time))
           (not (null (member 'apropos-list (apropos-list \"APROPOS\")))))))",
    "(T T T T T T :ANY :ANY T NIL NIL NIL 12 2 ((:BEFORE) NIL) \"updated doc\" 2 \"V=42hi!\" \"V=42\" T T T T T T NIL T NIL (10 20) \"res\" 3 (15 30 14 19 11 2026) T T)"
);

deftest_ansi!(
    ansi_printer_clos_filestreams_subtypep_and_utf8_reader,
    "(progn
       (defclass batch2-box () ((v :initarg :v)))
       (defmethod make-instance :around ((c (eql (find-class 'batch2-box))) &key (v 0))
         (call-next-method c :v (+ v 100)))
       (defgeneric batch2-sum (x)
         (:method-combination +)
         (:method + ((x integer)) 1)
         (:method + ((x real)) 2)
         (:method + ((x number)) 4))
       (let* ((rt (copy-readtable nil))
              (_ (setf (readtable-case rt) :downcase))
              (sym1 '\\€)
              (sym2 '|€|)
              (b (make-instance 'batch2-box :v 5))
              (radix-str (with-output-to-string (*standard-output*)
                           (let ((*print-base* 2) (*print-radix* t))
                             (prin1 5))))
              (pp-str (with-output-to-string (os)
                        (pprint-logical-block (os '(1 2 . 3) :prefix \"[\" :suffix \"]\")
                          (write (pprint-pop) :stream os)
                          (write-string \" \" os)
                          (write (pprint-pop) :stream os)
                          (write-string \" \" os)
                          (pprint-pop))))
              (fresh-res (with-output-to-string (os)
                           (fresh-line os)
                           (write-string \"a\" os)
                           (fresh-line os)
                           (fresh-line os)))
              (f-path \"/tmp/rucl-batch2-stream-test.txt\")
              (out-s (open f-path :direction :output :if-exists :supersede))
              (_ (write-string \"hello\" out-s))
              (pos-out (file-position out-s))
              (_ (close out-s))
              (in-s (open f-path :direction :input))
              (flen (file-length in-s))
              (c1 (read-char in-s))
              (pos-in (file-position in-s))
              (_ (file-position in-s 0))
              (line (read-line in-s))
              (_ (close in-s))
              (_ (ignore-errors (delete-file f-path)))
              (st1 (multiple-value-list (subtypep '(and symbol (not symbol)) nil)))
              (st2 (multiple-value-list (subtypep 'symbol 'atom)))
              (st3 (multiple-value-list (subtypep 'boolean 'symbol))))
           (list
             (readtable-case rt)
             (string= (symbol-name sym1) (symbol-name sym2))
             (slot-value b 'v)
             (batch2-sum 1)
             (typep #'make-instance 'standard-generic-function)
             radix-str
             pp-str
             fresh-res
             pos-out flen c1 pos-in line
             st1 st2 st3)))",
    "(:DOWNCASE T 105 7 T \"#b101\" \"[1 2 . 3]\" \"a
\" 5 5 #\\h 1 \"hello\" (T T) (T T) (T T))"
);

deftest_ansi!(
    ansi_clos_protocols_coerce_conditions_pathspecs_and_symbols,
    "(progn
       (defclass batch3-a ()
         ((r :initarg :r1 :initarg :r2 :reader b3-r)
          (c :initarg :c :allocation :class :accessor b3-c :initform :shared)
          (s :initarg :s :writer b3-w :initform 1)))
       (defclass batch3-b ()
         ((r :initarg :r :accessor b3-br)
          (extra :initform :fresh)))
       (let* ((a1 (make-instance 'batch3-a :r1 :first :r2 :second))
              (a2 (make-instance 'batch3-a :r2 :second-only))
              (_ (setf (b3-c a1) :updated-shared))
              (shared-seen (b3-c a2))
              (gf-setf-p (typep #'(setf b3-c) 'generic-function))
              (_ (b3-w 99 a1))
              (_ (reinitialize-instance a1 :s 77))
              (after-reinit (slot-value a1 's))
              (_ (change-class a1 'batch3-b))
              (changed-ok (list (eq (class-of a1) (find-class 'batch3-b))
                                (slot-value a1 'r)
                                (slot-value a1 'extra)))
              (mv-setf (let ((sym (copy-symbol 'batch3-tmp nil)))
                         (list (multiple-value-list (setf (symbol-value sym) (values 10 20)))
                               (multiple-value-list (setf (get sym :k) (values 30 40)))
                               (multiple-value-list (setf (symbol-plist sym) (values '(:x 1) 50)))
                               (get sym :x))))
              (disjoint-ok (list (stringp *standard-output*)
                                 (stringp *readtable*)
                                 (pathnamep *standard-input*)
                                 (simple-vector-p *standard-output*)
                                 (typep *readtable* 'readtable)
                                 (type-of *readtable*)
                                 (multiple-value-list (subtypep 'generic-function 'slot-object))
                                 (multiple-value-list (subtypep 'standard-generic-function 'slot-object))))
              (bv (coerce '(1 0 1 1) 'bit-vector))
              (coerce-res (list (coerce #(#\\a #\\b) 'string)
                                (bit-vector-p bv)
                                (coerce bv 'list)
                                (funcall (coerce '(lambda (x) (+ x 3)) 'function) 4)
                                (typep (coerce 2.0d0 'single-float) 'single-float)
                                (handler-case (progn (coerce '(1 2) '(vector t 3)) :ok)
                                  (type-error () :ty-err))
                                (handler-case (progn (coerce 'if 'function) :ok)
                                  (type-error () :mac-err))))
              (cond1 (make-condition 'simple-type-error
                                     :datum :bad :expected-type 'integer
                                     :format-control \"bad ~S\" :format-arguments '(:x)))
              (cond2 (make-condition 'arithmetic-error :operation '+ :operands '(1 2)))
              (cond-ok (list (type-error-datum cond1)
                             (type-error-expected-type cond1)
                             (simple-condition-format-control cond1)
                             (arithmetic-error-operation cond2)
                             (arithmetic-error-operands cond2)
                             (handler-case (progn (type-error-datum (make-condition 'type-error)) :ok)
                               (unbound-slot (e) (list (cell-error-name e) (typep e 'unbound-slot))))))
              (f-path \"/tmp/rucl-batch3-pathspec.txt\")
              (s-out (open f-path :direction :output :if-exists :supersede))
              (_ (write-string \"hi\" s-out))
              (_ (close s-out))
              (probe-ok (and (probe-file s-out) (truename s-out) t))
              (_ (ignore-errors (delete-file f-path)))
              (wild-ok (handler-case (progn (probe-file \"/tmp/rucl-wild-*.txt\") :ok)
                         (file-error () :wild-err)))
              (puo-str (with-output-to-string (os)
                         (print-unreadable-object (123 os :type t)
                           (princ \"val\" os))))
              (puo-err (handler-case
                           (let ((*print-readably* t))
                             (with-output-to-string (os)
                               (print-unreadable-object (123 os :type t))))
                         (print-not-readable (c) (print-not-readable-object c))))
              (big-gs (symbol-name (let ((*gensym-counter* 100000000000000000000))
                                     (list (gensym \"B\") *gensym-counter*)
                                     (gensym \"B\"))))
              (rt-invert (let ((*readtable* (copy-readtable nil)))
                           (setf (readtable-case *readtable*) :invert)
                           (with-output-to-string (os)
                             (prin1 '|FOO| os)
                             (write-char #\\Space os)
                             (prin1 '|foo| os)
                             (write-char #\\Space os)
                             (prin1 '|Foo| os)))))
         (list (b3-r a2) shared-seen gf-setf-p after-reinit changed-ok
               mv-setf disjoint-ok coerce-res cond-ok probe-ok wild-ok
               puo-str puo-err big-gs rt-invert)))",
    "(:SECOND-ONLY :UPDATED-SHARED T 77 (T :FIRST :FRESH) ((10) (30) ((:X 1)) 1) (NIL NIL NIL NIL T READTABLE (T T) (T T)) (\"ab\" T (1 0 1 1) 7 T :TY-ERR :MAC-ERR) (:BAD INTEGER \"bad ~S\" + (1 2) (DATUM T)) T :WILD-ERR \"#<(INTEGER 0 123) val>\" 123 \"B100000000000000000001\" \"foo FOO Foo\")"
);

deftest_ansi!(
    ansi_batch1_symbols_files_pathnames_reader_printer,
    "(progn
       (defclass b1-clos () ((x :initarg :x :initform 1)))
       (defstruct b1-st a (b 2))
       (setf (logical-pathname-translations \"B1HOST\")
             '((\"SRC;*.LISP\" \"/tmp/b1src/*.lisp\")
               (\"BIN;**;*.*\" \"/tmp/b1bin/**/*.*\")))
       (let ((c-clos (find-class 'b1-clos))
             (c-fix (find-class 'fixnum))
             (c-st (find-class 'b1-st))
             (p1 (make-pathname :directory '(:absolute \"tmp\") :name \"foo\" :type \"lsp\"))
             (p2 (parse-namestring \"/tmp/foo.lsp\"))
             (lp (logical-pathname \"B1HOST:SRC;TEST.LISP\"))
             (pkg-ext (or (find-package \"B1-TMP-PKG\") (make-package \"B1-TMP-PKG\" :use '()))))
         (export (intern \"EXT\" pkg-ext) pkg-ext)
         (intern \"INT\" pkg-ext)
         (let ((st (read-from-string \"#S(B1-ST :A 42)\")))
           (list
             ;; 1. First-class CLASS objects & metaclasses
             (class-name c-clos)
             (eq (class-of (make-instance c-clos)) c-clos)
             (typep c-clos 'standard-class)
             (typep c-fix 'built-in-class)
             (typep c-st 'structure-class)
             ;; 2. Symbols: fboundp, macro-function, boundp, gentemp type-error, interactive vars
             (not (null (fboundp 'defun)))
             (not (null (macro-function 'cond)))
             (boundp '&key)
             (boundp 'single-float)
             (boundp '*)
             (handler-case (progn (gentemp 123) :ok) (type-error () :ty))
             (handler-case (progn (coerce 'when 'function) :ok) (type-error () :mac))
             ;; 3. Pathnames & logical pathnames
             (pathnamep p1)
             (equal p1 p2)
             (equalp p1 p2)
             (typep lp 'logical-pathname)
             (namestring (translate-logical-pathname lp))
             (equal #P\"/tmp/foo.lsp\" p1)
             ;; 4. Reader: readtable-case, *read-base*, *read-suppress*
             (let ((*readtable* (copy-readtable)))
               (setf (readtable-case *readtable*) :invert)
               (list (symbol-name (read-from-string \"zebr\\\\a\"))
                     (symbol-name (read-from-string \"ZEBR\\\\a\"))))
             (let ((*read-base* 16))
               (list (read-from-string \"FF\")
                     (read-from-string \"10.\")))
             (let ((*read-suppress* t))
               (list (read-from-string \"#99RXYZ\")
                     (read-from-string \"#C(1 2 3)\")))
             ;; 5. Printer & FORMAT ~R / commas / prefixes / #S / #P
             (prin1-to-string st)
             (prin1-to-string p1)
             (princ-to-string p1)
             (list (prin1-to-string (find-symbol \"EXT\" pkg-ext))
                   (prin1-to-string (find-symbol \"INT\" pkg-ext)))
             (list (format nil \"~:D\" -1234567)
                   (format nil \"~2R\" 42)
                   (format nil \"~16,4,'0R\" 255)
                   (format nil \"~R\" 1234)
                   (format nil \"~:R\" 21)
                   (format nil \"~@R\" 1994)
                   (format nil \"~:@R\" 4))))))",
    "(B1-CLOS T T T T T T NIL NIL T :TY :MAC T T T T \"/tmp/b1src/test.lisp\" T (\"ZEBRa\" \"zebra\") (255 10) (NIL NIL) \"#S(B1-ST :A 42 :B 2)\" \"#P\\\"/tmp/foo.lsp\\\"\" \"/tmp/foo.lsp\" (\"B1-TMP-PKG:EXT\" \"B1-TMP-PKG::INT\") (\"-1,234,567\" \"101010\" \"00FF\" \"one thousand two hundred thirty-four\" \"twenty-first\" \"MCMXCIV\" \"IIII\"))"
);

deftest_ansi!(
    ansi_batch2_files_pathnames_format_printer_subtypep,
    "(progn
       (defun b2-fmt-fn (s arg colon at &rest params)
         (declare (ignore colon at params))
         (princ (list arg) s))
       (setf (logical-pathname-translations \"B2HOST\")
             '((\"*\" \"/tmp/rucl-b2-*.txt\")
               (\"*.*\" \"/tmp/rucl-b2-*.txt\")
               (\"*.*.*\" \"/tmp/rucl-b2-*.txt\")))
       (defclass b2-cls () ())
       (declaim (special *b2-dyn*))
       (defun b2-read-dyn () *b2-dyn*)
       (let* ((lp (logical-pathname \"B2HOST:TEST\"))
              (p #P\"/tmp/rucl-b2-direct.txt\")
              (cls (find-class 'b2-cls))
              (circ (list 1 2)))
         (setf (cdr (cdr circ)) circ)
         (with-open-file (s p :direction :output :if-exists :supersede)
           (write-string \"ok\" s))
         (with-open-file (s lp :direction :output :if-exists :supersede)
           (write-string \"lp\" s))
         (prog1
             (list
              ;; 1. Files & Pathnames
              (with-open-file (s p) (read-line s))
              (with-open-file (s lp)
                (list (typep (pathname s) 'logical-pathname) (read-line s)))
              (handler-case (with-open-file (s #P\"/tmp/rucl-b2-*.txt\") nil)
                (file-error () :wild-err))
              (handler-case (make-pathname :directory '(:absolute :up))
                (file-error (c) (pathnamep (file-error-pathname c))))
              (pathname-version (logical-pathname \"B2HOST:FOO.LISP.NEWEST\"))
              (pathname-match-p #P\"/a/b.txt\" #P\"/a/*.txt\")
              (pathname-match-p #P\"/a/b.txt\" #P\"/c/*.txt\")
              (pathname-match-p (make-pathname :name \"a\" :type :wild)
                                (make-pathname :name \"a\"))
              ;; 2. PRINT-NOT-READABLE & WITH-STANDARD-IO-SYNTAX
              (handler-case (let ((*print-readably* t))
                              (prin1-to-string (make-pathname :directory '(:relative))))
                (print-not-readable (c) (pathnamep (print-not-readable-object c))))
              (let ((*print-base* 16)
                    (*print-readably* nil)
                    (*readtable* (copy-readtable)))
                (setf (readtable-case *readtable*) :invert)
                (with-standard-io-syntax
                  (list *print-base* *print-readably* (readtable-case *readtable*)
                        (write-to-string 16))))
              ;; 3. FORMAT / FORMATTER
              (format nil \"~{~A~^,~}\" '(1 2 3))
              (format nil \"~:{~A~:^,~A~}\" '((1 2) (3 4)))
              (format nil \"~:(hello WORLD~)\")
              (format nil \"~@{~A~^|~}\" 'a 'b 'c)
              (format nil \"~:@{(~A.~A)~}\" '(1 2) '(3 4))
              (list (format nil \"~@[x=~A~]\" 5) (format nil \"~@[x=~A~]\" nil))
              (format nil \"~[~;one~:;other~]\" 5)
              (list (format nil \"~D item~:P\" 1)
                    (format nil \"~D item~:P\" 2)
                    (format nil \"~D pupp~:@P\" 1)
                    (format nil \"~D pupp~:@P\" 2))
              (format nil \"~/b2-fmt-fn/\" 7)
              (format nil \"~,2E\" 12.5)
              (format nil \"~,3G\" 12.5)
              (format nil \"~$\" 3.5)
              (format nil \"~:C\" #\\Space)
              (format nil \"a~5Tb\")
              (let* ((tail nil)
                     (out (with-output-to-string (s)
                            (setf tail (funcall (formatter \"~:(~A~^!~)\") s 'hi 'more)))))
                (list out tail))
              (with-output-to-string (s)
                (funcall (formatter \"~:(~A~^!~)\") s 'hi))
              ;; 4. Printer
              (let ((*print-level* 2)) (prin1-to-string '(1 (2 (3)))))
              (let ((*print-length* 2)) (prin1-to-string '(1 2 3 4)))
              (let ((*print-circle* t)) (prin1-to-string circ))
              (let ((r (read-from-string (write-to-string circ :circle t))))
                (and (consp r) (eql (car r) 1) (eq (cddr r) r)))
              (let ((*b2-dyn* 42)) (b2-read-dyn))
              (let ((*print-array* t))
                (list (prin1-to-string (make-array '(2 2) :initial-contents '((1 2) (3 4))))
                      (prin1-to-string (make-array nil :initial-element 9))))
              ;; 5. Types & Classes
              (progn
                (setf (class-name cls) 'b2-cls-renamed)
                (setf (find-class 'b2-cls-renamed) cls)
                (setf (find-class 'b2-cls) nil)
                (let ((inst (make-instance cls)))
                  (list (class-name cls)
                        (eq (class-of inst) cls)
                        (type-of inst)
                        (progn
                          (setf (class-name cls) nil)
                          (eq (type-of inst) cls)))))
              (list
               (multiple-value-list (subtypep '(integer 0 5) '(integer 0 10)))
               (multiple-value-list (subtypep '(or (integer 1 3) (integer 4 6)) '(integer 1 6)))
               (multiple-value-list (subtypep '(integer 1 10) '(or (integer 1 5) (integer 6 10))))
               (multiple-value-list (subtypep '(and fixnum (not (eql 0))) 'integer))
               (multiple-value-list (subtypep '(vector character) 'string))
               (multiple-value-list (subtypep 'string '(vector character)))
               (multiple-value-list (subtypep '(simple-array * (2 3)) '(array * (* 3))))
               (multiple-value-list (subtypep '(and integer symbol) 'nil)))
              ;; 6. FASL DECLAIM & Pathname literal round-trip
              (let* ((lsp #P\"/tmp/rucl-b2-fasl.lsp\")
                     (fasl (make-pathname :type \"fasl\" :defaults lsp)))
                (with-open-file (s lsp :direction :output :if-exists :supersede)
                  (write-string \"(declaim (special *b2-fasl-sp*))\" s)
                  (terpri s)
                  (write-string \"(defparameter *b2-fasl-pn* #P\\\"/tmp/rucl-b2-lit.txt\\\")\" s)
                  (terpri s)
                  (write-string \"(defun b2-fasl-fn () (list *b2-fasl-sp* (pathname-name *b2-fasl-pn*)))\" s)
                  (terpri s))
                (prog1
                    (progn
                      (compile-file lsp :output-file fasl)
                      (makunbound '*b2-fasl-pn*)
                      (fmakunbound 'b2-fasl-fn)
                      (load fasl)
                      (let ((*b2-fasl-sp* 77)) (b2-fasl-fn)))
                  (ignore-errors (delete-file lsp))
                  (ignore-errors (delete-file fasl))))
              ;; 7. Dynamic *PACKAGE* read & COMPILE-FILE
              (let ((*package* (find-package :keyword)))
                (read-from-string \"b2-kw\"))
              (let* ((pkg (make-package \"B2-DYN-PKG\" :use '(\"CL\")))
                     (lsp #P\"/tmp/rucl-b2-dynpkg.lsp\")
                     (fasl (make-pathname :type \"fasl\" :defaults lsp)))
                (with-open-file (s lsp :direction :output :if-exists :supersede)
                  (write-string \"(defun b2-pkg-fn () 123)\" s)
                  (terpri s))
                (prog1
                    (progn
                      (let ((*package* pkg))
                        (compile-file lsp :output-file fasl))
                      (let ((sym (find-symbol \"B2-PKG-FN\" pkg)))
                        (fmakunbound sym)
                        (let ((*package* pkg))
                          (load fasl))
                        (list (not (null sym)) (funcall sym))))
                  (ignore-errors (delete-file lsp))
                  (ignore-errors (delete-file fasl))
                  (ignore-errors (delete-package pkg)))))
           (ignore-errors (delete-file p))
           (ignore-errors (delete-file lp)))))",
    "(\"ok\" (T \"lp\") :WILD-ERR T :NEWEST T NIL T T (10 T :UPCASE \"16\") \"1,2,3\" \"1,23\" \"Hello World\" \"A|B|C\" \"(1.2)(3.4)\" (\"x=5\" \"\") \"other\" (\"1 item\" \"2 items\" \"1 puppy\" \"2 puppies\") \"(7)\" \"1.25e+1\" \"12.5    \" \"3.50\" \"Space\" \"a    b\" (\"Hi!\" (MORE)) \"Hi\" \"(1 (2 #))\" \"(1 2 ...)\" \"#1=(1 2 . #1#)\" T 42 (\"#2A((1 2) (3 4))\" \"#0A9\") (B2-CLS-RENAMED T B2-CLS-RENAMED T) ((T T) (T T) (T T) (T T) (T T) (NIL T) (T T) (T T)) (77 \"rucl-b2-lit\") :B2-KW (T 123))"
);

deftest_ansi!(
    ansi_bootstrap_macros_hygienic_nested_expansions,
    "(labels ((expand-all (form)
               (if (atom form)
                   form
                   (let ((exp (macroexpand form)))
                     (if (atom exp)
                         exp
                         (cons (car exp) (mapcar #'expand-all (cdr exp))))))))
       (list
         ;; Nested PROG1 via macroexpansion must preserve outer first-form value
         (eval (expand-all '(prog1 10 (prog1 20 30))))
         ;; Nested OR via macroexpansion must not clobber outer temp
         (eval (expand-all '(or (or nil 42) 99)))
         (eval (expand-all '(let ((hit 0))
                              (list (or (progn (incf hit) nil)
                                        (or nil (progn (incf hit) 7))
                                        99)
                                    hit))))
         ;; Nested DOLIST via macroexpansion must not clobber outer cursor or go tags,
         ;; and must bind var to NIL for result-form
         (eval (expand-all '(let ((pairs nil))
                              (dolist (x '(1 2) (list x (nreverse pairs)))
                                (dolist (y '(a b))
                                  (push (list x y) pairs))))))
         ;; Nested DOTIMES via macroexpansion must not clobber outer limit or go tags,
         ;; and must bind var to count for result-form
         (eval (expand-all '(let ((sum 0))
                              (dotimes (i 3 (list i sum))
                                (dotimes (j 4)
                                  (incf sum (+ (* i 10) j)))))))
         ;; Negative count DOTIMES returns 0 for var in result-form
         (eval (expand-all '(dotimes (i -3 i))))
         ;; Expansion temp bindings must be uninterned gensyms
         (let ((or-var (caar (cadr (macroexpand-1 '(or a b)))))
               (p1-var (caar (cadr (macroexpand-1 '(prog1 a b)))))
               (dl-var (caar (cadr (caddr (macroexpand-1 '(dolist (x xs) x))))))
               (dt-var (caar (cadr (caddr (macroexpand-1 '(dotimes (i 5) i)))))))
           (list (null (symbol-package or-var))
                 (null (symbol-package p1-var))
                 (null (symbol-package dl-var))
                 (null (symbol-package dt-var))))))",
    "(10 42 (7 2) (NIL ((1 A) (1 B) (2 A) (2 B))) (3 138) 0 (T T T T))"
);

deftest_ansi!(
    ansi_nested_handler_bind_outer_catches_builtin_error,
    "(list
       ;; Non-matching inner handler-bind must allow outer handler-bind to catch builtin TYPE-ERROR/PROGRAM-ERROR
       (block done
         (handler-bind ((error (lambda (c) (return-from done (list :outer (type-of c))))))
           (handler-bind ((style-warning (lambda (c) (declare (ignore c)) :ignored)))
             (car 42))))
       ;; Declining inner matching handler must allow outer handler-bind to handle it, without re-triggering inner
       (let ((calls nil))
         (list
           (block done
             (handler-bind ((error (lambda (c)
                                     (push :outer calls)
                                     (return-from done (list :caught (type-of c))))))
               (handler-bind ((error (lambda (c)
                                       (declare (ignore c))
                                       (push :inner calls)
                                       nil)))
                 (+ 1 :not-a-number))))
           (nreverse calls))))",
    "((:OUTER TYPE-ERROR) ((:CAUGHT TYPE-ERROR) (:INNER :OUTER)))"
);

deftest_ansi!(
    ansi_tier1_handler_bind_resignal_no_overflow_and_order,
    "(list
       ;; Re-signaling from inside a handler must NOT re-trigger the same handler (must hit outer handler)
       (block top
         (handler-bind ((error (lambda (c) (declare (ignore c)) (return-from top :outer-ok))))
           (handler-bind ((error (lambda (c) (declare (ignore c)) (error \"Blah\"))))
             (restart-case
               (restart-case
                 (error \"Boo\")
                 (foo () 'bad))
               (foo () 'good)))))
       ;; Actually invoking outer restart from re-signal (restart-case.25)
       (handler-bind
         ((error #'(lambda (c2) (invoke-restart (find-restart 'foo c2)))))
         (handler-bind
           ((error #'(lambda (c) (declare (ignore c)) (error \"Blah\"))))
           (restart-case
             (restart-case
               (error \"Boo!\")
               (foo () 'bad))
             (foo () 'good))))
       ;; Left-to-right clause priority inside one handler-bind
       (let ((order nil))
         (block done
           (handler-bind ((simple-error (lambda (c) (declare (ignore c)) (push :first order) nil))
                          (error (lambda (c) (declare (ignore c)) (push :second order) (return-from done (nreverse order)))))
             (error \"boom\")))))",
    "(:OUTER-OK GOOD (:FIRST :SECOND))"
);

deftest_ansi!(
    ansi_tier1_loop_finish_named_finally_and_array_rank_types,
    "(list
       (loop named foo do (loop-finish) finally (return-from foo :good))
       (let ()
         (defun tier1-lf-fn ()
           (loop named foo
                 for x from 1 to 10
                 when (= x 3) do (loop-finish)
                 finally (return-from foo (+ x 100))))
         (compile 'tier1-lf-fn)
         (tier1-lf-fn))
       (typep #(1 2 3) '(array * nil))
       (typep (make-array nil :initial-element 7) '(array * nil))
       (typep (make-array nil :initial-element 7) '(array * 0))
       (typep #(1 2 3) '(array * 0))
       (typep #(1 2 3) '(array * 1))
       (typep #2A((1 2) (3 4)) '(array * (2 2)))
       (typep #2A((1 2) (3 4)) '(array * (* 2)))
       (typep #2A((1 2) (3 4)) '(array * 1))
       (typep #(1 2 3) '(vector * 3))
       (typep #(1 2 3) '(vector * 4)))",
    "(:GOOD 103 NIL T T NIL T T T NIL T NIL)"
);

deftest_ansi!(
    ansi_tier1_equalp_shortstr_vector_and_sublis_keys,
    "(list
       (equalp \"ab\" #(#\\a #\\b))
       (equalp \"AB\" #(#\\a #\\b))
       (equalp #(#\\A #\\B) \"ab\")
       (equalp \"hello world\" #(#\\H #\\e #\\L #\\l #\\O #\\Space #\\W #\\O #\\R #\\L #\\D))
       (sublis '(((a b) . (x y))) '(1 (a b) 2) :test #'equal)
       (nsublis '(((a b) . (x y))) (copy-tree '(1 (a b) 2)) :test #'equal)
       (sublis '((10 . :ten)) '((1 . 10) (2 . 20)) :key (lambda (x) (when (consp x) (cdr x)))))",
    "(T T T T (1 (X Y) 2) (1 (X Y) 2) (:TEN (2 . 20)))"
);

deftest_ansi!(
    ansi_tier1_assert_continue_and_check_type_store_value,
    "(list
       (let ((x 0))
         (handler-bind ((type-error (lambda (c) (incf x) (continue c))))
           (assert (> x 5) nil 'type-error))
         x)
       (let ((y nil))
         (handler-bind ((error (lambda (c)
                                 (setq y 17)
                                 (let ((r (find-restart 'continue c)))
                                   (when r (invoke-restart r))))))
           (assert y)
           y))
       (let ((z 'a))
         (handler-bind ((type-error (lambda (c) (store-value 15 c))))
           (list (check-type z number) z))))",
    "(6 17 (NIL 15))"
);

deftest_ansi!(
    ansi_tier1_non_operator_symbols_not_fbound_and_cl_ops_work,
    "(list
       (fboundp 'bignum)
       (fboundp 'array)
       (fboundp 'class)
       (fboundp 'condition)
       (fboundp 'declare)
       (fboundp 'fixnum)
       (fboundp 'simple-error)
       (fboundp 'type-error)
       (not (null (multiple-value-list (function-lambda-expression #'car))))
       (not (null (stream-external-format *standard-output*)))
       (pathnamep (translate-pathname \"foo.lisp\" \"*.lisp\" \"*.fasl\"))
       (handler-case (progn (invalid-method-error nil \"bad ~S\" 1) :no) (error () :signaled))
       (handler-case (progn (method-combination-error \"bad ~S\" 2) :no) (error () :signaled)))",
    "(NIL NIL NIL NIL NIL NIL NIL NIL T T T :SIGNALED :SIGNALED)"
);

deftest_ansi!(
    ansi_tier2_quasiquote_dotted_tail_and_vector,
    "(let ((x '(10 20))
           (y 99))
       (list
         `(437 . ,x)
         `(a b . ,y)
         `#(1 ,y ,@x 4)))",
    "((437 10 20) (A B . 99) #(1 99 10 20 4))"
);

deftest_ansi!(
    ansi_tier2_clos_defmethod_initialize_instance_keywords,
    "(progn
       (defclass tier2-enc ()
         ((name :initarg :name :reader tier2-enc-name)
          (limit :initarg :limit :initform 0 :reader tier2-enc-limit)))
       (defmethod initialize-instance :after ((obj tier2-enc) &key double-limit)
         (when double-limit
           (setf (slot-value obj 'limit) double-limit)))
       (let ((e (make-instance 'tier2-enc :name :ascii :double-limit 128)))
         (list (tier2-enc-name e) (tier2-enc-limit e))))",
    "(:ASCII 128)"
);

deftest_ansi!(
    ansi_tier2_sb_pcl_classp_and_sb_mop_exports,
    "(progn
       (defclass tier2-mop-c () ((s :initarg :s :reader tier2-mop-s)))
       (list
         (sb-pcl:classp (find-class 'tier2-mop-c))
         (sb-pcl:classp (make-instance 'tier2-mop-c :s 1))
         (sb-pcl:classp 42)
         (sb-mop:validate-superclass (find-class 'tier2-mop-c) (find-class 'standard-object))
         (not (eq (find-package \"SB-MOP\") (find-package \"CLOSER-MOP\")))))",
    "(T NIL NIL T T)"
);

deftest_ansi!(
    ansi_tier2_babel_map_deftype_unicode_string,
    "(progn
       (deftype t2-uchar () 'character)
       (deftype t2-ustr () '(vector t2-uchar *))
       (map 't2-ustr #'code-char '(65 66 67)))",
    "\"ABC\""
);

deftest_ansi!(
    ansi_tier2_loop_it_anaphoric_conditional,
    "(list
       (loop for x in '(1 nil 2 nil 3)
             when (and x (* x 10)) collect it)
       (loop for sym in '(car zzz-missing cdr)
             if (find-symbol (symbol-name sym) :cl)
             collect it
             else collect :miss))",
    "((10 20 30) (CAR :MISS CDR))"
);

deftest_ansi!(
    ansi_defconstant_and_mvl_arity_errors,
    "(list
       (handler-case (eval '(defconstant)) (program-error () :ok))
       (handler-case (eval '(defconstant x)) (program-error () :ok))
       (handler-case (eval '(defconstant 1 2)) (program-error () :ok))
       (handler-case (eval '(defconstant x 1 \"doc\" :extra)) (program-error () :ok))
       (handler-case (eval '(defconstant x 1 123)) (program-error () :ok))
       (handler-case (eval '(multiple-value-list)) (program-error () :ok))
       (handler-case (eval '(multiple-value-list 1 2)) (program-error () :ok)))",
    "(:OK :OK :OK :OK :OK :OK :OK)"
);

#[test]
fn ansi_load_with_file_default_pathname_defaults() {
    let tmp = std::env::temp_dir().join("rucl_test_dpd_file");
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    let target = tmp.join("helper.lisp");
    std::fs::write(&target, "(defparameter *dpd-loaded* 42)\n").unwrap();
    let dummy_file = tmp.join("entry.lisp");
    std::fs::write(&dummy_file, "").unwrap();

    let mut vm = rucl_vm::Vm::new();
    let code = format!(
        "(let ((*default-pathname-defaults* (pathname {:?}))) (load \"helper.lisp\") *dpd-loaded*)",
        dummy_file.to_string_lossy()
    );
    let res = vm.eval_str(&code).expect("load should resolve relative to file's directory");
    assert_eq!(vm.heap.prin1(res), "42");
    let _ = std::fs::remove_dir_all(&tmp);
}

deftest_ansi!(
    ansi_beyond_validation_errors,
    "(list
       (handler-case (typep nil 'not-a-type) (type-error () :ok))
       (handler-case (subtypep 'not-a-type t) (type-error () :ok))
       (handler-case (typep nil '(not nil nil)) (program-error () :ok))
       (handler-case (typep nil '(eql)) (program-error () :ok))
       (handler-case (typep nil '(member . foo)) (type-error () :ok))
       (handler-case (compile nil) (type-error () :ok))
       (handler-case (compile 42) (type-error () :ok))
       (handler-case (eval '(let ((x 1) (x 2)) x)) (program-error () :ok))
       (handler-case (eval '(let ((t 1)) t)) (program-error () :ok))
       (handler-case (eval '(let () (declare (type . foo)) nil)) (program-error () :ok))
       (handler-case (eval '(defun tmp-decl-err () nil (declare))) (program-error () :ok)))",
    "(:OK :OK :OK :OK :OK :OK :OK :OK :OK :OK :OK)"
);
