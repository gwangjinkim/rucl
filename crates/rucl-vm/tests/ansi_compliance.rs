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
                    (tier-after (sb-ext:function-tier #'cf-square))
                    (comp-after (compiled-function-p #'cf-square))
                    (mode-after sb-ext:*evaluator-mode*)
                    (res (cf-square 9)))
               (list (stringp out-path) tier-after comp-after mode-after res)))"#
    );

    let val = vm.eval_str(&code).unwrap();
    let _ = std::fs::remove_file(&tmp_path);
    assert_eq!(vm.heap.prin1(val), "(T 1 T :INTERPRET 81)");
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
             (asm (disassemble 'fib-comp)))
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
    for &sym_name in &ANSI_CL_978_SYMBOLS {
        let sym_id = vm.heap.symbols.intern_in(cl_pkg, sym_name);
        let entry = vm.heap.symbols.get(sym_id);
        assert_eq!(
            entry.package, cl_pkg,
            "Symbol {sym_name} must belong to COMMON-LISP"
        );
        assert!(
            entry.function != rucl_core::Value::UNBOUND || entry.value != rucl_core::Value::UNBOUND,
            "ANSI CL symbol {sym_name} must be bound to a function, macro, special operator, or value"
        );
    }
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

#[test]
#[ignore = "benchmark"]
fn bench_gabriel_vm_bytecode_clos_and_snapshots() {
    use std::time::Instant;

    let mut vm = Vm::new();

    // 1. Gabriel TAK(18, 12, 6) — 63,609 recursive function calls
    vm.eval_str(
        "(defun tak (x y z)
           (if (<= x y)
               z
               (tak (tak (- x 1) y z)
                    (tak (- y 1) z x)
                    (tak (- z 1) x y))))
         (compile 'tak)",
    )
    .unwrap();
    let t0 = Instant::now();
    let tak_res = vm.eval_str("(tak 18 12 6)").unwrap();
    let tak_elapsed = t0.elapsed();
    assert_eq!(tak_res.as_fixnum(), Some(7));
    println!(
        "[BENCH] Gabriel TAK(18,12,6) [63,609 recursive calls, Tier-1 Bytecode]: {:?} ({:.1} ns/call)",
        tak_elapsed,
        tak_elapsed.as_nanos() as f64 / 63_609.0
    );

    // 2. Tight Loop Summation (1,000,000 iterations in Tier-1 Bytecode)
    vm.eval_str(
        "(defun sum-loop (n)
           (let ((i 0) (acc 0))
             (tagbody
               top
               (if (<= i n)
                   (progn
                     (setq acc (+ acc i))
                     (setq i (+ i 1))
                     (go top))))
             acc))
         (compile 'sum-loop)",
    )
    .unwrap();
    let t1 = Instant::now();
    let sum_res = vm.eval_str("(sum-loop 1000000)").unwrap();
    let sum_elapsed = t1.elapsed();
    assert_eq!(sum_res.as_fixnum(), Some(500_000_500_000));
    println!(
        "[BENCH] 1,000,000 Loop Iterations (Tier-1 Bytecode): {:?} ({:.2} ns/iter)",
        sum_elapsed,
        sum_elapsed.as_nanos() as f64 / 1_000_000.0
    );

    // 3. AI-Agent Heap Snapshot & Rollback (10,000 CoW world branches)
    let t2 = Instant::now();
    for _ in 0..10_000 {
        let snap = vm.heap.snapshot();
        let _ = vm
            .heap
            .cons(rucl_core::Value::from_fixnum(1), rucl_core::Value::NIL);
        vm.heap.rollback(snap);
    }
    let snap_elapsed = t2.elapsed();
    println!(
        "[BENCH] 10,000 Heap Snapshot + Rollback cycles: {:?} ({:.1} ns/cycle)",
        snap_elapsed,
        snap_elapsed.as_nanos() as f64 / 10_000.0
    );
}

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
