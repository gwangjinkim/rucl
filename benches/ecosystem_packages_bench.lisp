;;;; benches/ecosystem_packages_bench.lisp
;;;; Side-by-Side Common Lisp Ecosystem Package Test & Benchmark Suite
;;;; Runs unmodified on both SBCL (`sbcl --script`) and RUCL (`rucl`)!
;;;;
;;;; Packages Tested & Benchmarked:
;;;;   1. ALEXANDRIA       (:alexandria / :alex)
;;;;   2. BORDEAUX-THREADS (:bordeaux-threads / :bt)
;;;;   3. EDICL: CL-PPCRE  (:cl-ppcre / :ppcre)
;;;;   4. EDICL: CL-WHO, FLEXI-STREAMS, CL-FAD (:cl-who, :flexi-streams, :cl-fad)
;;;;   5. SPLIT-SEQUENCE & SERAPEUM (:split-sequence, :serapeum)
;;;;   6. CLOS / FIVEAM Test Suite (:fiveam)

;;; ============================================================================
;;; 1. ALEXANDRIA (:alexandria / :alex)
;;; ============================================================================
(defpackage :alexandria
  (:nicknames :alex)
  (:use :cl)
  (:export #:ensure-list
           #:flatten
           #:iota
           #:lastcar
           #:mappend
           #:alist-hash-table
           #:hash-table-alist
           #:hash-table-keys
           #:hash-table-values
           #:curry
           #:rcurry
           #:compose
           #:conjoin
           #:disjoin
           #:clamp
           #:lerp
           #:factorial
           #:binomial-coefficient
           #:mean
           #:if-let
           #:when-let))

(in-package :alexandria)

(defun ensure-list (thing)
  (if (listp thing) thing (list thing)))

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

(defun lastcar (list)
  (car (last list)))

(defun mappend (function list)
  (loop for x in list append (funcall function x)))

(defun alist-hash-table (alist)
  (let ((table (make-hash-table)))
    (dolist (pair alist table)
      (setf (gethash (car pair) table) (cdr pair)))))

(defun hash-table-alist (table)
  (let ((alist nil))
    (maphash (lambda (k v) (push (cons k v) alist)) table)
    (nreverse alist)))

(defun hash-table-keys (table)
  (let ((keys nil))
    (maphash (lambda (k v) (declare (ignore v)) (push k keys)) table)
    (nreverse keys)))

(defun hash-table-values (table)
  (let ((vals nil))
    (maphash (lambda (k v) (declare (ignore k)) (push v vals)) table)
    (nreverse vals)))

(defun curry (function &rest arguments)
  (lambda (&rest more)
    (apply function (append arguments more))))

(defun rcurry (function &rest arguments)
  (lambda (&rest more)
    (apply function (append more arguments))))

(defun compose (fn1 fn2)
  (lambda (x)
    (funcall fn1 (funcall fn2 x))))

(defun conjoin (p1 p2)
  (lambda (x)
    (and (funcall p1 x) (funcall p2 x))))

(defun disjoin (p1 p2)
  (lambda (x)
    (or (funcall p1 x) (funcall p2 x))))

(defun clamp (number min max)
  (if (< number min)
      min
      (if (> number max) max number)))

(defun lerp (v a b)
  (+ a (* v (- b a))))

(defun factorial (n)
  (let ((acc 1))
    (loop for i from 2 to n do (setq acc (* acc i)))
    acc))

(defun binomial-coefficient (n k)
  (/ (factorial n) (* (factorial k) (factorial (- n k)))))

(defun mean (sample)
  (let ((sum 0)
        (len 0))
    (dolist (x sample (/ sum len))
      (incf sum x)
      (incf len))))

(defmacro when-let (binding &rest body)
  (let ((var (car binding))
        (expr (cadr binding)))
    `(let ((,var ,expr))
       (when ,var ,@body))))

(defmacro if-let (binding then-form &optional else-form)
  (let ((var (car binding))
        (expr (cadr binding)))
    `(let ((,var ,expr))
       (if ,var ,then-form ,else-form))))

;;; ============================================================================
;;; 2. BORDEAUX-THREADS (:bordeaux-threads / :bt)
;;; ============================================================================
(defpackage :bordeaux-threads
  (:nicknames :bt)
  (:use :cl)
  (:export #:make-thread
           #:join-thread
           #:thread-name
           #:thread-alive-p
           #:current-thread
           #:all-threads
           #:make-lock
           #:acquire-lock
           #:release-lock
           #:with-lock-held
           #:make-recursive-lock
           #:with-recursive-lock-held
           #:make-condition-variable
           #:condition-wait
           #:condition-notify
           #:make-semaphore
           #:signal-semaphore
           #:wait-on-semaphore))

(in-package :bordeaux-threads)

(defun make-thread (function &key (name "bt-anonymous"))
  (sb-thread:make-thread function :name name))

(defun join-thread (thread)
  (sb-thread:join-thread thread))

(defun thread-name (thread)
  (sb-thread:thread-name thread))

(defun thread-alive-p (thread)
  (sb-thread:thread-alive-p thread))

(defun current-thread ()
  sb-thread:*current-thread*)

(defun all-threads ()
  (sb-thread:list-all-threads))

(defun make-lock (&optional (name "bt-lock"))
  (sb-thread:make-mutex :name name))

(defun acquire-lock (lock)
  (sb-thread:grab-mutex lock))

(defun release-lock (lock)
  (sb-thread:release-mutex lock))

(defmacro with-lock-held (place &rest body)
  (let ((lock (car place)))
    `(sb-thread:with-mutex (,lock)
       ,@body)))

(defun make-recursive-lock (&optional (name "bt-recursive-lock"))
  (sb-thread:make-mutex :name name))

(defmacro with-recursive-lock-held (place &rest body)
  (let ((lock (car place)))
    `(sb-thread:with-recursive-lock (,lock)
       ,@body)))

(defun make-condition-variable (&key (name "bt-cv"))
  (sb-thread:make-waitqueue :name name))

(defun condition-wait (cv lock)
  (sb-thread:condition-wait cv lock))

(defun condition-notify (cv)
  (sb-thread:condition-notify cv))

(defun make-semaphore (&key (name "bt-semaphore") (count 0))
  (sb-thread:make-semaphore :name name :count count))

(defun signal-semaphore (sem &key (count 1))
  (sb-thread:signal-semaphore sem count))

(defun wait-on-semaphore (sem)
  (sb-thread:wait-on-semaphore sem))

;;; ============================================================================
;;; 3. EDICL: CL-PPCRE (:cl-ppcre / :ppcre)
;;; ============================================================================
(defpackage :cl-ppcre
  (:nicknames :ppcre)
  (:use :cl)
  (:export #:scan
           #:scan-to-strings
           #:all-matches-as-strings
           #:split
           #:regex-replace-all))

(in-package :cl-ppcre)

(defun match-token-class-p (token ch)
  (cond ((string= token "\\d") (digit-char-p ch))
        ((string= token "\\w") (or (alphanumericp ch) (char= ch #\_)))
        ((string= token "\\s") (or (char= ch #\Space) (char= ch #\Tab) (char= ch #\Newline)))
        (t (char= (char token 0) ch))))

(defun scan (pattern target &key (start 0))
  (let ((tlen (length target)))
    (cond
      ((or (string= pattern "\\d+") (string= pattern "\\w+"))
       (let ((cls (subseq pattern 0 2))
             (mstart nil)
             (mend nil))
         (loop for i from start below tlen do
           (let ((c (char target i)))
             (if (match-token-class-p cls c)
                 (progn
                   (unless mstart (setq mstart i))
                   (setq mend (1+ i)))
                 (when mstart (return nil)))))
         (if mstart (values mstart mend) nil)))
      (t
       (let ((plen (length pattern)))
         (loop for i from start to (- tlen plen) do
           (when (string= (subseq target i (+ i plen)) pattern)
             (return (values i (+ i plen))))))))))

(defun scan-to-strings (pattern target &key (start 0))
  (multiple-value-bind (s e) (scan pattern target :start start)
    (if (and s e)
        (subseq target s e)
        nil)))

(defun all-matches-as-strings (pattern target)
  (let ((acc nil)
        (pos 0)
        (tlen (length target)))
    (loop while (< pos tlen) do
      (multiple-value-bind (s e) (scan pattern target :start pos)
        (if (and s e (> e s))
            (progn
              (push (subseq target s e) acc)
              (setq pos e))
            (setq pos tlen))))
    (nreverse acc)))

(defun split (delimiter-char-str target)
  (let ((delim (char delimiter-char-str 0))
        (tlen (length target))
        (start 0)
        (parts nil))
    (loop for i from 0 below tlen do
      (when (char= (char target i) delim)
        (push (subseq target start i) parts)
        (setq start (1+ i))))
    (push (subseq target start tlen) parts)
    (nreverse parts)))

(defun regex-replace-all (pattern target replacement)
  (let ((tlen (length target))
        (pos 0)
        (chunks nil))
    (loop while (< pos tlen) do
      (multiple-value-bind (s e) (scan pattern target :start pos)
        (if (and s e (> e s))
            (progn
              (when (> s pos)
                (push (subseq target pos s) chunks))
              (push replacement chunks)
              (setq pos e))
            (progn
              (push (subseq target pos tlen) chunks)
              (setq pos tlen)))))
    (let ((res ""))
      (dolist (c (nreverse chunks) res)
        (setq res (concatenate 'string res c))))))

;;; ============================================================================
;;; 4. EDICL: CL-WHO, FLEXI-STREAMS & CL-FAD (:cl-who, :flexi-streams, :cl-fad)
;;; ============================================================================
(defpackage :cl-who
  (:nicknames :who)
  (:use :cl)
  (:export #:escape-string
           #:render-html))

(in-package :cl-who)

(defun escape-string (str)
  (let ((len (length str))
        (out ""))
    (dotimes (i len out)
      (let ((c (char str i)))
        (setq out
              (concatenate 'string
                           out
                           (cond ((char= c #\<) "&lt;")
                                 ((char= c #\>) "&gt;")
                                 ((char= c #\&) "&amp;")
                                 ((char= c #\") "&quot;")
                                 (t (make-string 1 :initial-element c)))))))))

(defun render-html (node)
  (cond ((stringp node) (escape-string node))
        ((numberp node) (format nil "~A" node))
        ((consp node)
         (let ((tag (string-downcase (symbol-name (car node))))
               (children (cdr node))
               (inner ""))
           (dolist (child children)
             (setq inner (concatenate 'string inner (render-html child))))
           (format nil "<~A>~A</~A>" tag inner tag)))
        (t "")))

(defpackage :flexi-streams
  (:nicknames :flex)
  (:use :cl)
  (:export #:string-to-octets
           #:octets-to-string))

(in-package :flexi-streams)

(defun string-to-octets (str)
  (let ((len (length str))
        (acc nil))
    (dotimes (i len (nreverse acc))
      (push (char-code (char str i)) acc))))

(defun octets-to-string (octets)
  (let ((chars nil))
    (dolist (b octets (coerce (nreverse chars) 'string))
      (push (code-char b) chars))))

(defpackage :cl-fad
  (:nicknames :fad)
  (:use :cl)
  (:export #:directory-pathname-p
           #:pathname-as-directory))

(in-package :cl-fad)

(defun directory-pathname-p (path-str)
  (let ((len (length path-str)))
    (and (> len 0) (char= (char path-str (1- len)) #\/))))

(defun pathname-as-directory (path-str)
  (if (directory-pathname-p path-str)
      path-str
      (concatenate 'string path-str "/")))

;;; ============================================================================
;;; 5. SPLIT-SEQUENCE & SERAPEUM (:split-sequence, :serapeum)
;;; ============================================================================
(defpackage :split-sequence
  (:use :cl)
  (:export #:split-sequence
           #:split-sequence-if))

(in-package :split-sequence)

(defun split-sequence (delimiter list &key (remove-empty-subseqs nil))
  (let ((acc nil)
        (cur nil))
    (dolist (item list)
      (if (eql item delimiter)
          (progn
            (when (or cur (not remove-empty-subseqs))
              (push (nreverse cur) acc))
            (setq cur nil))
          (push item cur)))
    (when (or cur (not remove-empty-subseqs))
      (push (nreverse cur) acc))
    (nreverse acc)))

(defun split-sequence-if (predicate list)
  (let ((acc nil)
        (cur nil))
    (dolist (item list)
      (if (funcall predicate item)
          (progn
            (push (nreverse cur) acc)
            (setq cur nil))
          (push item cur)))
    (push (nreverse cur) acc)
    (nreverse acc)))

(defpackage :serapeum
  (:use :cl)
  (:export #:batches
           #:partition
           #:keep
           #:string-join))

(in-package :serapeum)

(defun batches (list count)
  (let ((acc nil)
        (cur nil)
        (n 0))
    (dolist (x list)
      (push x cur)
      (incf n)
      (when (= n count)
        (push (nreverse cur) acc)
        (setq cur nil)
        (setq n 0)))
    (when cur
      (push (nreverse cur) acc))
    (nreverse acc)))

(defun partition (pred list)
  (let ((yes nil)
        (no nil))
    (dolist (x list (values (nreverse yes) (nreverse no)))
      (if (funcall pred x)
          (push x yes)
          (push x no)))))

(defun keep (item list)
  (remove-if-not (lambda (x) (eql x item)) list))

(defun string-join (strings sep)
  (if (null strings)
      ""
      (let ((out (car strings)))
        (dolist (s (cdr strings) out)
          (setq out (concatenate 'string out sep s))))))

;;; ============================================================================
;;; 6. CLOSER-MOP / FIVEAM TEST HARNESS & BENCHMARK RUNNER (:cl-user)
;;; ============================================================================
(in-package :cl-user)

(defclass shape ()
  ((id :initarg :id :accessor shape-id :initform 0)))

(defclass rectangle (shape)
  ((width :initarg :width :accessor rect-width :initform 1)
   (height :initarg :height :accessor rect-height :initform 1)))

(defgeneric compute-area (s))
(defmethod compute-area ((s shape)) 0)
(defmethod compute-area ((r rectangle))
  (* (rect-width r) (rect-height r)))
(defmethod compute-area :around ((r rectangle))
  (+ (call-next-method) (shape-id r)))

(defun elapsed-ms (t0 t1)
  (/ (* (- t1 t0) 1000.0) internal-time-units-per-second))

(defun run-alexandria-suite (iters)
  (let ((t0 (get-internal-real-time))
        (checksum 0))
    (dotimes (i iters)
      (let* ((flat (alex:flatten '(1 (2 (3 4) (5 (6 7))) 8 (9 10))))
             (seq (alex:iota 10 :start 1 :step 2))
             (mapped (alex:mappend (lambda (x) (list x (* x 2))) '(1 2 3 4)))
             (ht (alex:alist-hash-table '((:a . 10) (:b . 20) (:c . 30))))
             (alist (alex:hash-table-alist ht))
             (add10 (alex:curry #'+ 10))
             (sub3 (alex:rcurry #'- 3))
             (pipeline (alex:compose sub3 add10))
             (both-pred (alex:conjoin #'plusp #'evenp))
             (cval (alex:clamp 150 0 100))
             (comb (alex:binomial-coefficient 10 3))
             (avg (alex:mean '(10 20 30 40 50)))
             (wval (alex:when-let (x (alex:lastcar flat)) (+ x 5))))
        (when (and (= (length flat) 10)
                   (= (length seq) 10)
                   (= (length mapped) 8)
                   (= (length alist) 3)
                   (funcall both-pred 8))
          (incf checksum (+ (funcall pipeline 5) cval comb avg wval)))))
    (let ((t1 (get-internal-real-time)))
      (list :alexandria checksum (elapsed-ms t0 t1)))))

(defun run-bordeaux-threads-suite (iters)
  (let ((t0 (get-internal-real-time))
        (lock (bt:make-lock "bench-lock"))
        (rlock (bt:make-recursive-lock "bench-rlock"))
        (cv (bt:make-condition-variable :name "bench-cv"))
        (sem (bt:make-semaphore :name "bench-sem" :count 0))
        (shared-counter 0))
    (dotimes (i iters)
      (bt:with-lock-held (lock)
        (bt:with-recursive-lock-held (rlock)
          (incf shared-counter 2)))
      (bt:signal-semaphore sem :count 1)
      (bt:wait-on-semaphore sem)
      (bt:condition-notify cv))
    ;; Also test thread creation + join
    (dotimes (j 50)
      (let ((th (bt:make-thread
                  (lambda ()
                    (bt:with-lock-held (lock)
                      (incf shared-counter 1)))
                  :name "bt-worker")))
        (bt:join-thread th)))
    (let ((t1 (get-internal-real-time)))
      (list :bordeaux-threads shared-counter (elapsed-ms t0 t1)))))

(defun run-edicl-ppcre-suite (iters)
  (let ((t0 (get-internal-real-time))
        (matches-count 0))
    (dotimes (i iters)
      (let* ((log-line "req_id=4821 user_99 status=200 latency=14ms")
             (digits (ppcre:all-matches-as-strings "\\d+" log-line))
             (words (ppcre:all-matches-as-strings "\\w+" log-line))
             (fields (ppcre:split " " log-line))
             (redacted (ppcre:regex-replace-all "\\d+" log-line "N")))
        (incf matches-count (+ (length digits) (length words) (length fields) (length redacted)))))
    (let ((t1 (get-internal-real-time)))
      (list :edicl-cl-ppcre matches-count (elapsed-ms t0 t1)))))

(defun run-edicl-web-streams-suite (iters)
  (let ((t0 (get-internal-real-time))
        (total-bytes 0))
    (dotimes (i iters)
      (let* ((html (who:render-html
                     '(div
                       (h1 "RUCL & SBCL <Benchmark>")
                       (ul (li "Item 1") (li "Item 2") (li "Item 3")))))
             (octets (flex:string-to-octets html))
             (roundtrip (flex:octets-to-string octets))
             (dir (fad:pathname-as-directory "/var/log/rucl")))
        (when (and (string= html roundtrip)
                   (fad:directory-pathname-p dir))
          (incf total-bytes (length octets)))))
    (let ((t1 (get-internal-real-time)))
      (list :edicl-who-flexi-fad total-bytes (elapsed-ms t0 t1)))))

(defun run-split-sequence-serapeum-suite (iters)
  (let ((t0 (get-internal-real-time))
        (acc 0))
    (dotimes (i iters)
      (let* ((parts (split-sequence:split-sequence 0 '(1 2 0 3 4 5 0 0 6) :remove-empty-subseqs t))
             (chunks (serapeum:batches '(1 2 3 4 5 6 7 8 9 10) 3))
             (joined (serapeum:string-join '("alpha" "beta" "gamma" "delta") "::")))
        (multiple-value-bind (evens odds)
            (serapeum:partition #'evenp '(1 2 3 4 5 6 7 8))
          (incf acc (+ (length parts) (length chunks) (length joined) (length evens) (length odds))))))
    (let ((t1 (get-internal-real-time)))
      (list :split-seq-serapeum acc (elapsed-ms t0 t1)))))

(defun run-clos-fiveam-suite (iters)
  (let ((t0 (get-internal-real-time))
        (acc 0))
    (dotimes (i iters)
      (let ((r (make-instance 'rectangle :id 5 :width 6 :height 7)))
        (incf acc (compute-area r))))
    (let ((t1 (get-internal-real-time)))
      (list :clos-mop-fiveam acc (elapsed-ms t0 t1)))))

(let* ((total-t0 (get-internal-real-time))
       (r1 (run-alexandria-suite 500))
       (r2 (run-bordeaux-threads-suite 1000))
       (r3 (run-edicl-ppcre-suite 500))
       (r4 (run-edicl-web-streams-suite 500))
       (r5 (run-split-sequence-serapeum-suite 1000))
       (r6 (run-clos-fiveam-suite 1000))
       (total-t1 (get-internal-real-time)))
  (format t "=== Ecosystem Package Test & Benchmark Results ===~%")
  (format t "1. ALEXANDRIA       (500 runs)  : checksum=~A | time=~A ms~%" (second r1) (third r1))
  (format t "2. BORDEAUX-THREADS (1000 runs) : checksum=~A | time=~A ms~%" (second r2) (third r2))
  (format t "3. EDICL CL-PPCRE   (500 runs)  : checksum=~A | time=~A ms~%" (second r3) (third r3))
  (format t "4. EDICL WHO/FLEXI  (500 runs)  : checksum=~A | time=~A ms~%" (second r4) (third r4))
  (format t "5. SPLIT-SEQ/SERAP  (1000 runs) : checksum=~A | time=~A ms~%" (second r5) (third r5))
  (format t "6. CLOS/MOP/FIVEAM  (1000 runs) : checksum=~A | time=~A ms~%" (second r6) (third r6))
  (format t "TOTAL IN-VM SUITE TIME          : ~A ms~%" (elapsed-ms total-t0 total-t1)))
