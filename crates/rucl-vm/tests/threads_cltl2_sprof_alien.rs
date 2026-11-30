//! Milestone 4.2 TDD Integration Tests:
//! - Real OS Threads (`SB-THREAD`, `SB-CONCURRENCY`, `BORDEAUX-THREADS`/`BT`)
//! - Shared mutex/waitqueue/semaphore/mailbox/queue synchronization across OS threads
//! - `SB-CLTL2` lexical/environment introspection & `MACROEXPAND-ALL`
//! - `SB-SPROF` sampling/call profiler (`DEBUG_FLAG_PROFILE`)
//! - Upgraded `SB-SYS` `(setf sap-ref-*)`, `SB-ALIEN` structs/slots/deref, `CFFI` structs/enums/strings
//! - End-to-end Quicklisp-idiom multi-subsystem integration gate

use rucl_vm::Vm;

#[test]
fn os_threads_mutex_condvar_semaphore_and_bordeaux_threads() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            r#"(progn
                 (defvar *counter* 0)
                 (defvar *ready* nil)
                 (let ((lk (bt:make-lock "cnt-lock"))
                       (rlk (bt:make-recursive-lock "rec-lock"))
                       (wq (bt:make-condition-variable :name "wq"))
                       (c-lk (bt:make-lock "cond-lock"))
                       (sem (sb-thread:make-semaphore :name "s" :count 0)))
                   ;; 1. Basic thread return values, names, predicates, and recursive locks
                   (let* ((t1 (sb-thread:make-thread
                               (lambda ()
                                 (bt:with-recursive-lock-held (rlk)
                                   (bt:with-recursive-lock-held (rlk)
                                     (+ 20 22))))
                               :name "worker-42"))
                          (v1 (sb-thread:join-thread t1)))
                     ;; 2. 4 real OS threads racing to increment *counter* 50 times each under lock => 200
                     (let ((workers
                             (loop repeat 4
                                   collect (bt:make-thread
                                            (lambda ()
                                              (dotimes (i 50)
                                                (bt:with-lock-held (lk)
                                                  (incf *counter*))))
                                            :name "inc-worker"))))
                       (dolist (w workers)
                         (bt:join-thread w))
                       ;; 3. Semaphore producer / consumer
                       (let ((sem-prod (sb-thread:make-thread
                                        (lambda ()
                                          (sb-thread:signal-semaphore sem 2))
                                        :name "sem-prod")))
                         (sb-thread:wait-on-semaphore sem)
                         (sb-thread:wait-on-semaphore sem)
                         (sb-thread:join-thread sem-prod))
                       ;; 4. Waitqueue / Condition-variable handshake
                       (let ((cv-waiter (bt:make-thread
                                         (lambda ()
                                           (bt:with-lock-held (c-lk)
                                             (loop until *ready*
                                                   do (bt:condition-wait wq c-lk))
                                             :woke-up))
                                         :name "cv-waiter"))
                             (cv-notifier (bt:make-thread
                                           (lambda ()
                                             (bt:with-lock-held (c-lk)
                                               (setf *ready* t)
                                               (bt:condition-notify wq)))
                                           :name "cv-notifier")))
                         (let ((w-res (bt:join-thread cv-waiter)))
                           (bt:join-thread cv-notifier)
                           (list (sb-thread:threadp t1)
                                 (bt:threadp t1)
                                 (sb-thread:thread-name t1)
                                 (sb-thread:thread-alive-p t1)
                                 (sb-thread:threadp sb-thread:*current-thread*)
                                 (bt:threadp (bt:current-thread))
                                 (>= (length (bt:all-threads)) 1)
                                 v1
                                 *counter*
                                 (sb-thread:semaphore-count sem)
                                 w-res)))))))"#,
        )
        .unwrap();
    assert_eq!(
        vm.heap.prin1(res),
        "(T T \"worker-42\" NIL T T T 42 200 0 :WOKE-UP)"
    );
}

#[test]
fn sb_concurrency_mailboxes_and_queues_across_threads() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            r#"(let ((mb (sb-concurrency:make-mailbox :name "jobs"))
                     (q (sb-concurrency:make-queue :name "fifo")))
                 (sb-concurrency:enqueue :a q)
                 (sb-concurrency:enqueue :b q)
                 (let ((q-before (sb-concurrency:queue-count q))
                       (d1 (sb-concurrency:dequeue q))
                       (d2 (sb-concurrency:dequeue q))
                       (q-empty (sb-concurrency:queue-empty-p q))
                       (prod (sb-thread:make-thread
                              (lambda ()
                                (sb-concurrency:send-message mb 100)
                                (sb-concurrency:send-message mb 200)
                                :sent)
                              :name "mb-prod"))
                       (cons (sb-thread:make-thread
                              (lambda ()
                                (+ (sb-concurrency:receive-message mb)
                                   (sb-concurrency:receive-message mb)))
                              :name "mb-cons")))
                   (sb-thread:join-thread prod)
                   (let ((sum (sb-thread:join-thread cons)))
                     (list q-before d1 d2 q-empty
                           (sb-concurrency:mailbox-empty-p mb)
                           (sb-concurrency:mailbox-count mb)
                           (sb-concurrency:receive-message-no-hang mb)
                           sum))))"#,
        )
        .unwrap();
    assert_eq!(vm.heap.prin1(res), "(2 :A :B T T 0 NIL 300)");
}

#[test]
fn sb_cltl2_environment_and_macroexpand_all() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            r#"(progn
                 (defvar *cltl2-special* 10)
                 (defconstant +cltl2-const+ 99)
                 (defmacro my-twice (x) `(+ ,x ,x))
                 (defun cltl2-fn (x) x)
                 (let* ((vi-spec (multiple-value-list (sb-cltl2:variable-information '*cltl2-special*)))
                        (vi-const (sb-cltl2:variable-information '+cltl2-const+))
                        (vi-none (sb-cltl2:variable-information 'unseen-var-xyz))
                        (fi-fn (sb-cltl2:function-information 'cltl2-fn))
                        (fi-mac (sb-cltl2:function-information 'my-twice))
                        (fi-sf (sb-cltl2:function-information 'if))
                        (di-decl (sb-cltl2:declaration-information 'declaration))
                        (di-opt (sb-cltl2:declaration-information 'optimize))
                        (aug-env (sb-cltl2:augment-environment nil :variable '(lex-v)))
                        (vi-aug (sb-cltl2:variable-information 'lex-v aug-env))
                        (expanded (sb-cltl2:macroexpand-all
                                   '(let ((y (my-twice 3)))
                                      (progn
                                        (quote (my-twice 9))
                                        (my-twice y)))))
                        (comp-res (sb-cltl2:compiler-let ((*cltl2-special* 77))
                                    (+ *cltl2-special* 1)))
                        (pm (sb-cltl2:parse-macro 'm '(a &optional (b 1)) '((list a b)))))
                   (list (first vi-spec)
                         vi-const
                         vi-none
                         fi-fn
                         fi-mac
                         fi-sf
                         (consp di-decl)
                         (consp di-opt)
                         vi-aug
                         expanded
                         comp-res
                         (consp pm))))"#,
        )
        .unwrap();
    assert_eq!(
        vm.heap.prin1(res),
        "(:SPECIAL :CONSTANT NIL :FUNCTION :MACRO :SPECIAL-FORM T T :LEXICAL (LET ((Y (+ 3 3))) (PROGN (QUOTE (MY-TWICE 9)) (+ Y Y))) 78 T)"
    );
}

#[test]
fn sb_sprof_profiler_captures_hot_calls_and_reports() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            r#"(progn
                 (defun prof-inner (n)
                   (+ n 1))
                 (defun prof-hot-loop (count)
                   (let ((acc 0))
                     (dotimes (i count acc)
                       (incf acc (prof-inner i)))))
                 (sb-sprof:reset)
                 (let* ((val nil)
                        (rep (with-output-to-string (out)
                               (sb-sprof:with-profiling (:max-samples 5000 :mode :cpu :report nil)
                                 (setf val (prof-hot-loop 25)))
                               (sb-sprof:report :stream out))))
                   (list val
                         (stringp rep)
                         (not (null (search "PROF-HOT-LOOP" rep)))
                         (not (null (search "PROF-INNER" rep))))))"#,
        )
        .unwrap();
    assert_eq!(vm.heap.prin1(res), "(325 T T T)");
}

#[test]
fn upgraded_sb_sys_sb_alien_cffi_and_quicklisp_idiom_gate() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            r#"(progn
                 ;; 1. Upgraded SB-SYS sap-ref setters & signed-sap-ref
                 (let* ((mem (cffi:foreign-alloc :uint8 :count 16))
                        (sap (sb-sys:int-sap mem)))
                   (setf (sb-sys:sap-ref-8 sap 0) 250)
                   (setf (sb-sys:sap-ref-16 sap 2) 50000)
                   (setf (sb-sys:sap-ref-32 sap 4) 123456)
                   (setf (sb-sys:sap-ref-64 sap 8) -42)
                   (let ((sys-ok (list (sb-sys:sap-ref-8 sap 0)
                                       (sb-sys:signed-sap-ref-8 sap 0)
                                       (sb-sys:sap-ref-16 sap 2)
                                       (sb-sys:sap-ref-32 sap 4)
                                       (sb-sys:signed-sap-ref-64 sap 8))))
                     (cffi:foreign-free mem)

                     ;; 2. Upgraded SB-ALIEN define-alien-type, with-alien, slot, deref, addr, null-alien
                     (sb-alien:define-alien-type point2d
                       (sb-alien:struct point2d (x sb-alien:int) (y sb-alien:int)))
                     (let ((alien-ok
                             (sb-alien:with-alien ((pt point2d)
                                                   (iv sb-alien:int))
                               (setf (sb-alien:slot pt 'x) 11)
                               (setf (sb-alien:slot pt 'y) 31)
                               (setf (sb-alien:deref iv) 7)
                               (list (sb-alien:slot pt 'x)
                                     (sb-alien:slot pt 'y)
                                     (sb-alien:deref iv)
                                     (sb-alien:null-alien (sb-alien:sap-alien 0 (* point2d)))
                                     (not (sb-alien:null-alien (sb-alien:addr pt)))
                                     (> (sb-alien:alien-size point2d) 0)))))

                       ;; 3. Upgraded CFFI defcstruct, defcenum, with-foreign-string, with-foreign-slots, foreign-funcall
                       (cffi:defcenum color (:red 1) (:green 2) (:blue 4))
                       (cffi:defcstruct rect
                         (w :int32)
                         (h :int32))
                       (let ((cffi-ok
                               (cffi:with-foreign-object (r '(:struct rect))
                                 (cffi:with-foreign-slots ((w h) r (:struct rect))
                                   (setf w 6)
                                   (setf h 7)
                                   (cffi:with-foreign-string (fs "rucl-ffi")
                                     (list (cffi:foreign-enum-value 'color :green)
                                           (cffi:foreign-enum-keyword 'color 4)
                                           (cffi:foreign-slot-value r '(:struct rect) 'w)
                                           (* w h)
                                           (cffi:foreign-slot-offset '(:struct rect) 'h)
                                           (equal (cffi:foreign-slot-names '(:struct rect)) '(w h))
                                           (cffi:foreign-string-to-lisp fs)
                                           (cffi:foreign-funcall "strlen" :string "hello" :int)))))))

                         ;; 4. Quicklisp-idiom multi-package pipeline combining SB-CLTL2 + BT + CONCURRENCY + CFFI + GRAY + POSIX + SPROF
                         (defpackage :ql-mini-app
                           (:use :cl))
                         (in-package :ql-mini-app)
                         (let* ((pid (sb-posix:getpid))
                                (q (sb-concurrency:make-queue))
                                (th (bt:make-thread
                                     (lambda ()
                                       (sb-concurrency:enqueue (* 3 7) q)
                                       :done))))
                           (bt:join-thread th)
                           (in-package :cl-user)
                           (list sys-ok alien-ok cffi-ok (> pid 0) (sb-concurrency:dequeue q))))))))"#,
        )
        .unwrap();
    assert_eq!(
        vm.heap.prin1(res),
        "((250 -6 50000 123456 -42) (11 31 7 T T T) (2 :BLUE 6 42 4 T \"rucl-ffi\" 5) T 21)"
    );
}

#[test]
fn os_threads_share_mutable_lexical_cells_compile_and_interpret() {
    for mode in [":COMPILE", ":INTERPRET"] {
        let mut vm = Vm::new();
        let code = format!(
            r#"(progn
                 (setq sb-ext:*evaluator-mode* {mode})
                 (let ((lock (bt:make-lock "lex-lock"))
                       (counter 0))
                   (dotimes (j 20)
                     (let ((th (bt:make-thread
                                 (lambda ()
                                   (bt:with-lock-held (lock)
                                     (incf counter 1)))
                                 :name "lex-seq-worker")))
                       (bt:join-thread th)))
                   counter))"#
        );
        let res = vm.eval_str(&code).unwrap();
        assert_eq!(res.as_fixnum(), Some(20), "mode {mode} failed");
    }
}

#[test]
fn os_threads_concurrent_contention_on_shared_lexical_cell() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            r#"(let ((lock (bt:make-lock "conc-lex-lock"))
                     (counter 0))
                 (let ((workers
                         (loop repeat 4
                               collect (bt:make-thread
                                        (lambda ()
                                          (dotimes (i 25)
                                            (bt:with-lock-held (lock)
                                              (incf counter 1))))
                                        :name "conc-lex-worker"))))
                   (dolist (w workers)
                     (bt:join-thread w))
                   counter))"#,
        )
        .unwrap();
    assert_eq!(res.as_fixnum(), Some(100));
}

#[test]
fn worker_pool_invalidates_core_cache_on_redefinition_and_repeats_cleanly() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            r#"(progn
                 (defun helper-v1 () 10)
                 (let ((r1 (bt:join-thread (bt:make-thread (lambda () (helper-v1))))))
                   (defun helper-v1 () 99)
                   (let ((r2 (bt:join-thread (bt:make-thread (lambda () (helper-v1)))))
                         (lock (bt:make-lock "rep-lock"))
                         (acc 0))
                     (dotimes (i 50)
                       (bt:join-thread
                         (bt:make-thread
                           (lambda ()
                             (bt:with-lock-held (lock)
                               (incf acc 1))))))
                     (list r1 r2 acc))))"#,
        )
        .unwrap();
    assert_eq!(vm.heap.prin1(res), "(10 99 50)");
}

#[test]
fn bordeaux_threads_worker_uses_clos_classes_and_methods() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            r#"
            (progn
              (defclass worker-box ()
                ((val :initarg :val :accessor worker-box-val)))
              (defclass worker-stream (sb-gray:fundamental-output-stream)
                ((acc :initform 0 :accessor worker-stream-acc)))
              (defgeneric worker-combine (box delta))
              (defmethod worker-combine :before ((box worker-box) delta)
                (declare (ignore delta))
                (incf (worker-box-val box) 1))
              (defmethod worker-combine ((box worker-box) delta)
                (+ (worker-box-val box) delta))
              (defmethod sb-gray:stream-write-byte ((s worker-stream) b)
                (incf (worker-stream-acc s) b)
                b)
              (deftype tiny-byte () '(unsigned-byte 8))
              (bt:join-thread
                (bt:make-thread
                  (lambda ()
                    (let ((b (make-instance 'worker-box :val 10))
                          (st (make-instance 'worker-stream)))
                      (setf (worker-box-val b) 20)
                      (write-byte 7 st)
                      (list (worker-combine b 5)
                            (worker-stream-acc st)
                            (typep 42 'tiny-byte))))
                  :name "clos-worker")))
            "#,
        )
        .unwrap();
    assert_eq!(vm.heap.prin1(res), "(26 7 T)");
}
