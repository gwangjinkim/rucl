//! Phase 6 Launch Acceptance Gate: Quicklisp Top-20 & SBCL Ecosystem Compatibility Suite.
//!
//! Exercises unmodified Common Lisp / SBCL library idioms across all Top-20 Quicklisp pillars
//! without network access:
//! 1. Utilities, Features, Split-Sequence, Serapeum, FiveAM
//! 2. Gray Streams, Babel UTF-8 Octets, Flexi-Streams, CL-PPCRE, Shasht JSON
//! 3. Trivial-Garbage (Weak Refs & Finalizers), Closer-MOP, CFFI, SB-INTROSPECT/CLTL2/SPROF
//! 4. Bordeaux-Threads, Lparallel Mailbox Worker Pool, Usocket/Hunchentoot Loopback HTTP

use rucl_vm::Vm;

#[test]
fn quicklisp_top20_core_utilities_and_features() {
    std::thread::Builder::new()
        .stack_size(8 * 1024 * 1024)
        .spawn(|| {
            let mut vm = Vm::new();
            let res = vm
                .eval_str(
                    r#"
                 ;; 1. trivial-features (*features*)
                 (assert (member :sbcl *features*))
                 (assert (member :rucl *features*))
                 (assert (member :ansi-cl *features*))
                 (assert (member :bordeaux-threads *features*))

                 ;; 2. alexandria idioms (curry, compose, with-gensyms, flatten, iota, if-let, hash-table-plist)
                 (defun ql-curry (fn &rest args)
                   (lambda (&rest more)
                     (apply fn (append args more))))
                 (defun ql-compose (f g)
                   (lambda (&rest args)
                     (funcall f (apply g args))))
                 (defmacro ql-if-let ((var test) then &optional else)
                   `(let ((,var ,test))
                      (if ,var ,then ,else)))
                 (defun ql-flatten (tree)
                   (let ((acc nil))
                     (labels ((walk (x)
                                (when x
                                  (if (consp x)
                                      (progn (walk (car x)) (walk (cdr x)))
                                      (push x acc)))))
                       (walk tree))
                     (nreverse acc)))
                 (defun ql-iota (n &key (start 0) (step 1))
                   (loop for i from 0 below n collect (+ start (* i step))))

                 ;; 3. split-sequence idiom
                 (defun ql-split-seq-if (pred seq &key remove-empty-subseqs)
                   (let ((res nil) (start 0) (len (length seq)))
                     (loop for i from 0 below len
                           when (funcall pred (aref seq i))
                           do (when (or (not remove-empty-subseqs) (> i start))
                                (push (subseq seq start i) res))
                              (setq start (1+ i))
                           finally (when (or (not remove-empty-subseqs) (> len start))
                                     (push (subseq seq start len) res)))
                     (nreverse res)))

                 ;; 4. serapeum-style FTYPE + ECASE + ASSURE
                 (declaim (ftype (function (fixnum fixnum) fixnum) ql-clamp))
                 (defun ql-clamp (lo x)
                   (declare (optimize (speed 3)) (type fixnum lo x))
                   (if (< x lo) lo x))
                 (defmacro ql-assure (ty form)
                   (let ((v (gensym "VAL")))
                     `(let ((,v ,form))
                        (assert (typep ,v ',ty))
                        ,v)))

                 ;; 5. fiveam-style micro test runner with handler-case
                 (let* ((add10 (ql-curry #'+ 10))
                        (dbl-add10 (ql-compose (lambda (x) (* x 2)) add10))
                        (flat (ql-flatten '(1 (2 (3 4)) 5)))
                        (seq (ql-iota 4 :start 1 :step 2))
                        (split (ql-split-seq-if (lambda (c) (char= c #\,)) "a,,b,c" :remove-empty-subseqs t))
                        (clamped (ql-assure integer (ql-clamp 5 2)))
                        (passed 0))
                   (dolist (chk (list (= (funcall dbl-add10 5) 30)
                                      (equal flat '(1 2 3 4 5))
                                      (equal seq '(1 3 5 7))
                                      (equal split '("a" "b" "c"))
                                      (= clamped 5)
                                      (ql-if-let (x 7) (= x 7) nil)))
                     (when chk (incf passed)))
                   (list passed
                         (stringp (rucl-ext:inferred-type 'ql-clamp))))"#,
                )
                .unwrap();
            assert_eq!(vm.heap.prin1(res), "(6 T)");
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn quicklisp_top20_streams_encodings_regex_json() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            r#"(progn
                 ;; 1. trivial-gray-streams + flexi-streams octet-buffer stream
                 (defclass ql-byte-pipe (sb-gray:fundamental-binary-input-stream
                                         sb-gray:fundamental-binary-output-stream)
                   ((buf :initform (make-array 0 :element-type '(unsigned-byte 8) :adjustable t :fill-pointer 0)
                         :accessor pipe-buf)
                    (pos :initform 0 :accessor pipe-pos)))
                 (defmethod sb-gray:stream-write-byte ((s ql-byte-pipe) b)
                   (vector-push-extend b (pipe-buf s))
                   b)
                 (defmethod sb-gray:stream-read-byte ((s ql-byte-pipe))
                   (if (< (pipe-pos s) (length (pipe-buf s)))
                       (prog1 (aref (pipe-buf s) (pipe-pos s))
                         (incf (pipe-pos s)))
                       :eof))

                 ;; 2. babel UTF-8 encode/decode roundtrip through Gray binary stream
                 (let* ((text "RUCL-λ-🚀")
                        (octets (sb-ext:string-to-octets text :external-format :utf-8))
                        (pipe (make-instance 'ql-byte-pipe)))
                   (loop for i from 0 below (length octets)
                         do (write-byte (aref octets i) pipe))
                   (let* ((read-back
                            (loop for b = (read-byte pipe nil :eof)
                                  until (eq b :eof)
                                  collect b))
                          (decoded (sb-ext:octets-to-string (coerce read-back 'vector)
                                                             :external-format :utf-8)))

                     ;; 3. cl-ppcre-style digit-run scanner
                     (defun ql-scan-ints (str)
                       (let ((out nil) (i 0) (n (length str)))
                         (loop while (< i n)
                               do (if (digit-char-p (char str i))
                                      (let ((start i))
                                        (loop while (and (< i n) (digit-char-p (char str i)))
                                              do (incf i))
                                        (push (parse-integer (subseq str start i)) out))
                                      (incf i)))
                         (nreverse out)))

                     ;; 4. shasht-style JSON key/value pair extraction over string stream
                     (let ((nums (ql-scan-ints "port=8080,workers=4,ok=1"))
                           (json-out (with-output-to-string (s)
                                       (format s "{\"ok\":true,\"nums\":[~{~D~^,~}]}" '(8080 4 1)))))
                       (list (string= decoded text)
                             nums
                             (not (null (search "\"ok\":true" json-out)))
                             json-out)))))"#,
        )
        .unwrap();
    assert_eq!(
        vm.heap.prin1(res),
        "(T (8080 4 1) T \"{\\\"ok\\\":true,\\\"nums\\\":[8080,4,1]}\")"
    );
}

#[test]
fn quicklisp_top20_garbage_mop_ffi_and_introspect() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            r#"(progn
                 ;; 1. trivial-garbage: weak pointers, finalizers, weak hash table
                 (let* ((obj (list :resource 42))
                        (wp (sb-ext:make-weak-pointer obj))
                        (wh (make-hash-table :weakness :key :test #'eq)))
                   (setf (gethash obj wh) :alive)
                   (sb-ext:finalize obj (lambda () nil))
                   (multiple-value-bind (val ok) (sb-ext:weak-pointer-value wp)

                     ;; 2. closer-mop / SB-MOP: hierarchy, CPL, slots, method combinations
                     (defclass mop-base ()
                       ((id :initarg :id :accessor mop-id)))
                     (defclass mop-child (mop-base)
                       ((tag :initarg :tag :accessor mop-tag)))
                     (defgeneric mop-render (x))
                     (defmethod mop-render ((x mop-base))
                       (list :base (mop-id x)))
                     (defmethod mop-render :around ((x mop-child))
                       (cons (mop-tag x) (call-next-method)))

                     (let* ((inst (make-instance 'mop-child :id 7 :tag :v1))
                            (cpl (sb-mop:compute-class-precedence-list (find-class 'mop-child)))
                            (subs (sb-mop:class-direct-subclasses (find-class 'mop-base)))
                            (slots (sb-mop:class-slots (find-class 'mop-child))))

                       ;; 3. CFFI struct / enum / foreign-string / foreign-funcall
                       (cffi:defcenum ql-mode (:fast 1) (:safe 2))
                       (cffi:defcstruct ql-pair (a :int32) (b :int32))
                       (let ((cffi-val
                               (cffi:with-foreign-object (p '(:struct ql-pair))
                                 (cffi:with-foreign-slots ((a b) p (:struct ql-pair))
                                   (setf a 19 b 23)
                                   (cffi:with-foreign-string (s "slynk")
                                     (list (+ a b)
                                           (cffi:foreign-enum-value 'ql-mode :safe)
                                           (cffi:foreign-funcall "strlen" :string "rucl" :int)
                                           (cffi:foreign-string-to-lisp s))))))

                             ;; 4. slynk / SB-INTROSPECT / SB-CLTL2 / SB-SPROF
                             (ll (sb-introspect:function-lambda-list 'mop-render))
                             (vi (sb-cltl2:function-information 'mop-render))
                             (exp (sb-cltl2:macroexpand-all '(when t (+ 1 2)))))
                         (sb-sprof:reset)
                         (let ((prof-rep
                                 (with-output-to-string (out)
                                   (sb-sprof:with-profiling (:max-samples 1000 :report nil)
                                     (dotimes (i 10) (mop-render inst)))
                                   (sb-sprof:report :stream out))))
                           (list ok
                                 (consp val)
                                 (eq (gethash obj wh) :alive)
                                 (mop-render inst)
                                 (>= (length cpl) 3)
                                 (not (null (member 'mop-child subs)))
                                 (= (length slots) 2)
                                 cffi-val
                                 (not (null ll))
                                 vi
                                 (equal exp '(IF T (PROGN (+ 1 2)) NIL))
                                 (not (null (search "MOP-RENDER" prof-rep))))))))))"#,
        )
        .unwrap();
    assert_eq!(
        vm.heap.prin1(res),
        "(T T T (:V1 :BASE 7) T T T (42 2 4 \"slynk\") T :FUNCTION T T)"
    );
}

#[test]
fn quicklisp_top20_concurrency_usocket_hunchentoot_lparallel() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            r#"(progn
                 ;; 1. lparallel-style worker pool fanning out across 2 OS threads via mailboxes
                 (let* ((jobs (sb-concurrency:make-mailbox :name "lp-in"))
                        (done (sb-concurrency:make-mailbox :name "lp-out"))
                        (workers
                          (loop for w from 1 to 2
                                collect (bt:make-thread
                                         (lambda ()
                                           (dotimes (k 2)
                                             (let ((n (sb-concurrency:receive-message jobs)))
                                               (sb-concurrency:send-message done (* n n))))
                                           :worker-done)
                                         :name "lp-worker"))))
                   (dolist (x '(2 3 4 5))
                     (sb-concurrency:send-message jobs x))
                   (dolist (w workers)
                     (bt:join-thread w))
                   (let ((sq-sum (+ (sb-concurrency:receive-message done)
                                    (sb-concurrency:receive-message done)
                                    (sb-concurrency:receive-message done)
                                    (sb-concurrency:receive-message done)))

                         ;; 2. usocket / hunchentoot-style loopback HTTP server/client over SB-BSD-SOCKETS
                         (http-res
                           (handler-case
                               (let ((srv (make-instance 'sb-bsd-sockets:inet-socket :type :stream :protocol :tcp)))
                                 (setf (sb-bsd-sockets:sockopt-reuse-address srv) t)
                                 (sb-bsd-sockets:socket-bind srv #(127 0 0 1) 0)
                                 (sb-bsd-sockets:socket-listen srv 4)
                                 (multiple-value-bind (ip port) (sb-bsd-sockets:socket-name srv)
                                   (declare (ignore ip))
                                   (let ((cli (make-instance 'sb-bsd-sockets:inet-socket :type :stream :protocol :tcp)))
                                     (sb-bsd-sockets:socket-connect cli #(127 0 0 1) port)
                                     (let* ((peer (sb-bsd-sockets:socket-accept srv))
                                            (cs (sb-bsd-sockets:socket-make-stream cli :input t :output t))
                                            (ps (sb-bsd-sockets:socket-make-stream peer :input t :output t)))
                                       (write-line "GET /health HTTP/1.1" cs)
                                       (force-output cs)
                                       (let ((req (read-line ps)))
                                         (write-line "HTTP/1.1 200 OK" ps)
                                         (write-line "OK-RUCL" ps)
                                         (force-output ps)
                                         (let ((status-line (read-line cs))
                                               (body-line (read-line cs)))
                                           (close cs)
                                           (close ps)
                                           (sb-bsd-sockets:socket-close cli)
                                           (sb-bsd-sockets:socket-close srv)
                                           (list req (list status-line body-line))))))))
                             (error (c)
                               (if (or (search "ermission" (princ-to-string c))
                                       (search "denied" (princ-to-string c))
                                       (search "not permitted" (string-downcase (princ-to-string c))))
                                   :sandbox-denied
                                   (error c))))))
                     (list sq-sum
                           (or (eq http-res :sandbox-denied)
                               (equal http-res '("GET /health HTTP/1.1" ("HTTP/1.1 200 OK" "OK-RUCL"))))))))"#,
        )
        .unwrap();
    assert_eq!(vm.heap.prin1(res), "(54 T)");
}
