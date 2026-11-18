;;;; ============================================================================
;;;; Real-World ANSI Common Lisp End-to-End Application Benchmark
;;;; Runs identically on RUCL and SBCL with zero implementation-specific code.
;;;; ============================================================================
;;;; Workloads:
;;;;   1. Recursive-Descent Expression Lexer/Parser + Constant-Folding Optimizer + Evaluator
;;;;   2. 9x9 Sudoku Backtracking Constraint Solver (hard instance)
;;;;   3. Weighted Graph Dijkstra Shortest-Path & Reachability Analyzer
;;;;   4. Log Aggregation & Report Formatter (hash-tables, sorting, FORMAT)
;;;; ============================================================================

(defpackage :realworld-app
  (:use :cl))

(in-package :realworld-app)

;;; ----------------------------------------------------------------------------
;;; 1. Expression Parser, Constant Folder & Bytecode-like Stack Evaluator
;;; ----------------------------------------------------------------------------
(defstruct ast-num val)
(defstruct ast-var name)
(defstruct ast-bin op left right)

(defun skip-ws (s pos len)
  (loop while (and (< pos len) (member (char s pos) '(#\Space #\Tab #\Newline)))
        do (incf pos))
  pos)

(defun parse-expr (s pos len)
  (multiple-value-bind (lhs p1) (parse-term s pos len)
    (let ((cur (skip-ws s p1 len)))
      (loop while (and (< cur len) (or (char= (char s cur) #\+) (char= (char s cur) #\-)))
            do (let ((op (if (char= (char s cur) #\+) :add :sub)))
                 (multiple-value-bind (rhs p2) (parse-term s (1+ cur) len)
                   (setq lhs (make-ast-bin :op op :left lhs :right rhs))
                   (setq cur (skip-ws s p2 len)))))
      (values lhs cur))))

(defun parse-term (s pos len)
  (multiple-value-bind (lhs p1) (parse-factor s pos len)
    (let ((cur (skip-ws s p1 len)))
      (loop while (and (< cur len) (char= (char s cur) #\*))
            do (multiple-value-bind (rhs p2) (parse-factor s (1+ cur) len)
                 (setq lhs (make-ast-bin :op :mul :left lhs :right rhs))
                 (setq cur (skip-ws s p2 len))))
      (values lhs cur))))

(defun parse-factor (s pos len)
  (let ((cur (skip-ws s pos len)))
    (cond
      ((and (< cur len) (char= (char s cur) #\())
       (multiple-value-bind (inner p1) (parse-expr s (1+ cur) len)
         (let ((p2 (skip-ws s p1 len)))
           (if (and (< p2 len) (char= (char s p2) #\)))
               (values inner (1+ p2))
               (values inner p2)))))
      ((and (< cur len) (digit-char-p (char s cur)))
       (let ((acc 0))
         (loop while (and (< cur len) (digit-char-p (char s cur)))
               do (setq acc (+ (* acc 10) (digit-char-p (char s cur))))
                  (incf cur))
         (values (make-ast-num :val acc) cur)))
      ((and (< cur len) (alpha-char-p (char s cur)))
       (let ((start cur))
         (loop while (and (< cur len) (alpha-char-p (char s cur)))
               do (incf cur))
         (values (make-ast-var :name (subseq s start cur)) cur)))
      (t (values (make-ast-num :val 0) cur)))))

(defun fold-ast (node)
  (if (ast-bin-p node)
      (let ((l (fold-ast (ast-bin-left node)))
            (r (fold-ast (ast-bin-right node))))
        (if (and (ast-num-p l) (ast-num-p r))
            (let ((lv (ast-num-val l))
                  (rv (ast-num-val r)))
              (make-ast-num
               :val (ecase (ast-bin-op node)
                      (:add (+ lv rv))
                      (:sub (- lv rv))
                      (:mul (* lv rv)))))
            (make-ast-bin :op (ast-bin-op node) :left l :right r)))
      node))

(defun eval-ast (node env)
  (cond
    ((ast-num-p node) (ast-num-val node))
    ((ast-var-p node) (or (gethash (ast-var-name node) env) 0))
    ((ast-bin-p node)
     (let ((lv (eval-ast (ast-bin-left node) env))
           (rv (eval-ast (ast-bin-right node) env)))
       (ecase (ast-bin-op node)
         (:add (+ lv rv))
         (:sub (- lv rv))
         (:mul (* lv rv)))))
    (t 0)))

(defun run-compiler-workload (iters)
  (let ((expr-str "(x + 3 * 4) * (y - 2) + (10 * 20 - 50) + (z * (x + y))")
        (env (make-hash-table :test #'equal))
        (sum 0))
    (dotimes (i iters sum)
      (setf (gethash "x" env) (mod i 17))
      (setf (gethash "y" env) (mod (+ i 5) 13))
      (setf (gethash "z" env) (mod (* i 3) 11))
      (multiple-value-bind (ast _) (parse-expr expr-str 0 (length expr-str))
        (declare (ignore _))
        (let ((folded (fold-ast ast)))
          (incf sum (eval-ast folded env)))))))

;;; ----------------------------------------------------------------------------
;;; 2. 9x9 Sudoku Backtracking Constraint Solver
;;; ----------------------------------------------------------------------------
(defun sudoku-valid-p (grid row col num)
  (let ((base-r (* 3 (floor row 3)))
        (base-c (* 3 (floor col 3))))
    (dotimes (i 9 t)
      (when (or (= (aref grid (+ (* row 9) i)) num)
                (= (aref grid (+ (* i 9) col)) num)
                (= (aref grid (+ (* (+ base-r (floor i 3)) 9)
                                 (+ base-c (mod i 3))))
                   num))
        (return nil)))))

(defun solve-sudoku (grid idx)
  (loop while (and (< idx 81) (/= (aref grid idx) 0))
        do (incf idx))
  (when (= idx 81)
    (return-from solve-sudoku t))
  (let ((r (floor idx 9))
        (c (mod idx 9)))
    (loop for num from 1 to 9 do
      (when (sudoku-valid-p grid r c num)
        (setf (aref grid idx) num)
        (when (solve-sudoku grid (1+ idx))
          (return-from solve-sudoku t))
        (setf (aref grid idx) 0)))
    nil))

(defun run-sudoku-workload (iters)
  (let ((puzzle #(5 3 0 0 7 0 0 0 0
                  6 0 0 1 9 5 0 0 0
                  0 9 8 0 0 0 0 6 0
                  8 0 0 0 6 0 0 0 3
                  4 0 0 8 0 3 0 0 1
                  7 0 0 0 2 0 0 0 6
                  0 6 0 0 0 0 2 8 0
                  0 0 0 4 1 9 0 0 5
                  0 0 0 0 8 0 0 7 9))
        (checksum 0))
    (dotimes (k iters checksum)
      (let ((g (make-array 81 :initial-element 0)))
        (dotimes (i 81) (setf (aref g i) (aref puzzle i)))
        (when (solve-sudoku g 0)
          (incf checksum (+ (* 100 (aref g 0)) (* 10 (aref g 40)) (aref g 80))))))))

;;; ----------------------------------------------------------------------------
;;; 3. Weighted Graph Dijkstra Shortest-Path Solver
;;; ----------------------------------------------------------------------------
(defun make-sample-graph (n)
  (let ((adj (make-array n :initial-element nil)))
    (dotimes (u n adj)
      (let ((edges nil))
        (when (< (1+ u) n)
          (push (cons (1+ u) (+ 1 (mod u 7))) edges))
        (when (< (+ u 3) n)
          (push (cons (+ u 3) (+ 2 (mod (* u 3) 11))) edges))
        (when (< (+ u 7) n)
          (push (cons (+ u 7) (+ 3 (mod (* u 5) 13))) edges))
        (setf (aref adj u) edges)))))

(defun dijkstra-all (adj n start)
  (let ((dist (make-array n :initial-element 999999999))
        (vis (make-array n :initial-element nil)))
    (setf (aref dist start) 0)
    (dotimes (_ n dist)
      (let ((u -1)
            (best 999999999))
        (dotimes (i n)
          (when (and (not (aref vis i)) (< (aref dist i) best))
            (setq best (aref dist i))
            (setq u i)))
        (when (= u -1) (return dist))
        (setf (aref vis u) t)
        (dolist (e (aref adj u))
          (let* ((v (car e))
                 (w (cdr e))
                 (nd (+ best w)))
            (when (< nd (aref dist v))
              (setf (aref dist v) nd))))))))

(defun run-graph-workload (iters)
  (let* ((n 60)
         (adj (make-sample-graph n))
         (total 0))
    (dotimes (k iters total)
      (let ((d (dijkstra-all adj n (mod k 5))))
        (incf total (aref d (1- n)))))))

;;; ----------------------------------------------------------------------------
;;; 4. Log Aggregation & Report Formatter
;;; ----------------------------------------------------------------------------
(defun run-log-workload (iters)
  (let ((endpoints #("/api/users" "/api/orders" "/api/items" "/health" "/login"))
        (counts (make-hash-table :test #'equal))
        (total-chars 0))
    (dotimes (i iters)
      (let* ((ep (aref endpoints (mod i 5)))
             (lat (+ 5 (mod (* i 17) 95)))
             (cur (gethash ep counts 0)))
        (setf (gethash ep counts) (+ cur lat))))
    (let ((rows nil))
      (maphash (lambda (k v) (push (cons k v) rows)) counts)
      (setq rows (sort rows #'> :key #'cdr))
      (dolist (r rows total-chars)
        (let ((line (format nil "~A=~D" (car r) (cdr r))))
          (incf total-chars (length line)))))))

;;; ----------------------------------------------------------------------------
;;; Main Entrypoint
;;; ----------------------------------------------------------------------------
(defun run-all ()
  (let* ((t0 (get-internal-real-time))
         (c1 (run-compiler-workload 400))
         (t1 (get-internal-real-time))
         (c2 (run-sudoku-workload 10))
         (t2 (get-internal-real-time))
         (c3 (run-graph-workload 50))
         (t3 (get-internal-real-time))
         (c4 (run-log-workload 2000))
         (t4 (get-internal-real-time))
         (u internal-time-units-per-second))
    (flet ((ms (a b) (/ (* 1000.0 (- b a)) u)))
      (format t "1. Expr Parser+Folder+Eval (400 runs): checksum=~D | time=~,2F ms~%" c1 (ms t0 t1))
      (format t "2. 9x9 Sudoku Solver       (10 runs) : checksum=~D | time=~,2F ms~%" c2 (ms t1 t2))
      (format t "3. Dijkstra 60-node Graph  (50 runs) : checksum=~D | time=~,2F ms~%" c3 (ms t2 t3))
      (format t "4. Log Aggregator+FORMAT   (2000 ops): checksum=~D | time=~,2F ms~%" c4 (ms t3 t4))
      (format t "TOTAL IN-VM TIME                     : ~,2F ms~%" (ms t0 t4)))))

(run-all)
