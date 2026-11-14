;;;; benches/wouldwork_bench.lisp
;;;; Classical AI Planning & Constraint Satisfaction Benchmark
;;;; Derived from Dave Brown & Gwang-Jin Kim's Wouldwork Planning System.
;;;; Runs unmodified on both SBCL (`sbcl --script`) and RUCL (`rucl`)!
;;;;
;;;; Problem Classes Tested:
;;;;   1. WW-BLOCKS3  : Blocks World 3-block tree search for EVERY solution
;;;;   2. WW-QUEENS8  : 8-Queens CSP Backtracking Search (16,000+ states explored)
;;;;   3. WW-HANOI    : Towers of Hanoi 3-Disk Graph Search with Cycle Pruning
;;;;   4. WW-TSP      : Traveling Salesperson 5-City Branch & Bound (Min-Value)
;;;;   5. WW-KNAP     : 0/1 Knapsack Branch & Bound Optimization
;;;;   6. WW-TRIANGLE : Peg Solitaire Triangle Jump Puzzle Search

(defpackage :wouldwork-bench
  (:use :cl)
  (:export #:run-wouldwork-suite))

(in-package :wouldwork-bench)

(defun elapsed-ms (t0 t1)
  (/ (float (- t1 t0))
     (/ (float internal-time-units-per-second) 1000.0)))

;;; ============================================================================
;;; 1. WW-BLOCKS3: Blocks World 3-Block Planning (All Solutions Search)
;;; ============================================================================

(defun blocks-cleartop-p (block on-relations)
  (not (dolist (pair on-relations nil)
         (when (eq (cdr pair) block)
           (return t)))))

(defun blocks-goal-p (on-relations)
  (let ((on-c (cdr (assoc 'c on-relations)))
        (on-b (cdr (assoc 'b on-relations)))
        (on-a (cdr (assoc 'a on-relations))))
    (or (and (eq on-c 't-table) (eq on-b 'c) (eq on-a 'b))
        (and (eq on-a 't-table) (eq on-b 'a) (eq on-c 'b)))))

(defun solve-blocks3 ()
  (let ((states-processed 0)
        (solutions-found 0))
    (labels ((search-tree (state depth max-depth)
               (incf states-processed)
               (when (blocks-goal-p state)
                 (incf solutions-found))
               (when (< depth max-depth)
                 (let ((blocks '(a b c))
                       (supports '(a b c t-table)))
                   (dolist (b blocks)
                     (when (blocks-cleartop-p b state)
                       (let ((curr-supp (cdr (assoc b state))))
                         (dolist (tgt supports)
                           (unless (or (eq tgt b) (eq tgt curr-supp))
                             (when (or (eq tgt 't-table) (blocks-cleartop-p tgt state))
                               (let ((next-state
                                       (mapcar (lambda (pair)
                                                 (if (eq (car pair) b)
                                                     (cons b tgt)
                                                     pair))
                                               state)))
                                 (search-tree next-state (1+ depth) max-depth))))))))))))
      (search-tree '((a . t-table) (b . t-table) (c . t-table)) 0 3))
    (list :states states-processed :solutions solutions-found)))

;;; ============================================================================
;;; 2. WW-QUEENS8: 8-Queens CSP Backtracking Search (Full State Space)
;;; ============================================================================

(defun solve-queens8 (all-solutions-p)
  (let ((states-processed 0)
        (solutions-count 0)
        (first-solution nil))
    (labels ((search-row (row placed)
               (incf states-processed)
               (if (> row 8)
                   (progn
                     (incf solutions-count)
                     (unless first-solution
                       (setf first-solution (reverse placed)))
                     all-solutions-p)
                   (let ((found-any nil))
                     (loop for col from 1 to 8 do
                       (let ((conflict nil))
                         (dolist (q placed)
                           (let ((q-row (car q))
                                 (q-col (cdr q)))
                             (when (or (= q-col col)
                                       (= (- row q-row) (- col q-col))
                                       (= (- row q-row) (- q-col col)))
                               (setf conflict t)
                               (return))))
                         (unless conflict
                           (let ((sub (search-row (1+ row) (cons (cons row col) placed))))
                             (when sub (setf found-any t))
                             (when (and (not all-solutions-p) first-solution)
                               (return t))))))
                     found-any))))
      (search-row 1 nil))
    (list :states states-processed :solutions solutions-count :first first-solution)))

;;; ============================================================================
;;; 3. WW-HANOI: Towers of Hanoi 3-Disk Graph Search (With State Deduplication)
;;; ============================================================================

(defun hanoi-goal-p (state)
  (and (eq (nth 0 state) 'p3)
       (eq (nth 1 state) 'p3)
       (eq (nth 2 state) 'p3)))

(defun solve-hanoi ()
  (let ((visited (make-hash-table :test 'equal))
        (states-processed 0)
        (min-moves nil))
    (labels ((state-key (state)
               (format nil "~A-~A-~A" (nth 0 state) (nth 1 state) (nth 2 state)))
             (dfs (state depth path)
               (incf states-processed)
               (let ((key (state-key state)))
                 (let ((prev-depth (gethash key visited)))
                   (if (and prev-depth (<= prev-depth depth))
                       nil
                       (progn
                         (setf (gethash key visited) depth)
                         (if (hanoi-goal-p state)
                             (progn
                               (if (or (null min-moves) (< depth min-moves))
                                   (setf min-moves depth))
                               t)
                             (if (and min-moves (>= (1+ depth) min-moves))
                                 nil
                                 (let ((pegs '(p1 p2 p3)))
                                   (dotimes (disk 3)
                                     (let ((from-peg (nth disk state)))
                                       (let ((smaller-disks-on-from nil))
                                         (dotimes (d disk)
                                           (when (eq (nth d state) from-peg)
                                             (setf smaller-disks-on-from t)))
                                         (unless smaller-disks-on-from
                                           (dolist (to-peg pegs)
                                             (unless (eq to-peg from-peg)
                                               (let ((smaller-disks-on-to nil))
                                                 (dotimes (d disk)
                                                   (when (eq (nth d state) to-peg)
                                                     (setf smaller-disks-on-to t)))
                                                 (unless smaller-disks-on-to
                                                   (let ((next-state (copy-list state)))
                                                     (setf (nth disk next-state) to-peg)
                                                     (dfs next-state (1+ depth)
                                                          (cons (list disk from-peg to-peg) path))))))))))))))))))))
      (dfs '(p1 p1 p1) 0 nil))
    (list :states states-processed :min-moves min-moves)))

;;; ============================================================================
;;; 4. WW-TSP: 5-City Traveling Salesperson Branch & Bound
;;; ============================================================================

(defparameter *tsp-distances*
  '((a (b . 3) (c . 1) (d . 5) (e . 8))
    (b (a . 3) (c . 6) (d . 7) (e . 9))
    (c (a . 1) (b . 6) (d . 4) (e . 2))
    (d (a . 5) (b . 7) (c . 4) (e . 3))
    (e (a . 8) (b . 9) (c . 2) (d . 3))))

(defun get-tsp-dist (from to)
  (cdr (assoc to (cdr (assoc from *tsp-distances*)))))

(defun solve-tsp ()
  (let ((best-dist 999999)
        (best-tour nil)
        (states-processed 0)
        (cities '(b c d e)))
    (labels ((search-tsp (curr-city path path-dist)
               (incf states-processed)
               (if (= (length path) 5)
                   (let* ((return-dist (get-tsp-dist curr-city 'a))
                          (total-dist (+ path-dist return-dist)))
                     (when (< total-dist best-dist)
                       (setf best-dist total-dist)
                       (setf best-tour (cons 'a path))))
                   (dolist (next-city cities)
                     (unless (member next-city path)
                       (let ((step-dist (get-tsp-dist curr-city next-city)))
                         (let ((new-dist (+ path-dist step-dist)))
                           (when (< new-dist best-dist)
                             (search-tsp next-city (cons next-city path) new-dist)))))))))
      (search-tsp 'a '(a) 0))
    (list :states states-processed :best-dist best-dist :tour best-tour)))

;;; ============================================================================
;;; 5. WW-KNAP: 0/1 Knapsack Branch & Bound Search
;;; ============================================================================

(defparameter *knap-items*
  '((1 10 60)
    (2 20 100)
    (3 30 120)
    (4 15 75)
    (5 25 90)
    (6 35 150)
    (7 12 70)
    (8 18 80)
    (9 22 95)
    (10 28 110)))

(defparameter *knap-capacity* 80)

(defun solve-knapsack ()
  (let ((best-val 0)
        (best-weight 0)
        (states-processed 0)
        (n (length *knap-items*)))
    (labels ((search-knap (idx curr-weight curr-val)
               (incf states-processed)
               (when (> curr-val best-val)
                 (setf best-val curr-val)
                 (setf best-weight curr-weight))
               (when (< idx n)
                 (let* ((item (nth idx *knap-items*))
                        (w (second item))
                        (v (third item)))
                   (when (<= (+ curr-weight w) *knap-capacity*)
                     (search-knap (1+ idx) (+ curr-weight w) (+ curr-val v)))
                   (search-knap (1+ idx) curr-weight curr-val)))))
      (search-knap 0 0 0))
    (list :states states-processed :best-val best-val :best-weight best-weight)))

;;; ============================================================================
;;; 6. WW-TRIANGLE: Peg Solitaire Triangle Jump Puzzle Search
;;; ============================================================================

(defparameter *triangle-jumps*
  '((1 2 4) (1 3 6)
    (2 4 7) (2 5 9)
    (3 5 8) (3 6 10)
    (4 2 1) (4 5 6) (4 7 11) (4 8 13)
    (5 8 12) (5 9 14)
    (6 3 1) (6 5 4) (6 9 13) (6 10 15)
    (7 4 2) (7 8 9)
    (8 5 3) (8 9 10)
    (9 5 2) (9 8 7)
    (10 6 3) (10 9 8)
    (11 7 4) (11 12 13)
    (12 8 5) (12 13 14)
    (13 8 4) (13 9 6) (13 12 11) (13 14 15)
    (14 9 5) (14 13 12)
    (15 10 6) (15 14 13)))

(defun solve-triangle-peg (max-solutions)
  (let ((states-processed 0)
        (solutions-count 0))
    (labels ((peg-present-p (board pos)
               (logbitp pos board))
             (dfs (board pegs-remaining)
               (incf states-processed)
               (if (= pegs-remaining 1)
                   (progn
                     (incf solutions-count)
                     (>= solutions-count max-solutions))
                   (let ((stop nil))
                     (dolist (j *triangle-jumps*)
                       (let ((from (first j))
                             (over (second j))
                             (to (third j)))
                         (when (and (peg-present-p board from)
                                    (peg-present-p board over)
                                    (not (peg-present-p board to)))
                           (let* ((b1 (logxor board (ash 1 from)))
                                  (b2 (logxor b1 (ash 1 over)))
                                  (b3 (logior b2 (ash 1 to))))
                             (when (dfs b3 (1- pegs-remaining))
                               (setf stop t)
                               (return))))))
                     stop))))
      (let ((initial-board 0))
        (loop for pos from 2 to 15 do
          (setf initial-board (logior initial-board (ash 1 pos))))
        (dfs initial-board 14)))
    (list :states states-processed :solutions solutions-count)))

;;; ============================================================================
;;; DRIVER & MULTI-ITERATION BENCHMARK HARNESS
;;; ============================================================================

(defun run-wouldwork-suite ()
  (format t "====================================================================~%")
  (format t "  WOULDWORK AI Planning & Constraint Satisfaction Benchmark Suite   ~%")
  (format t "  Implementation : ~A ~A~%" (lisp-implementation-type) (lisp-implementation-version))
  (format t "====================================================================~%")
  (force-output)

  (let ((total-t0 (get-internal-real-time)))

    ;; 1. BLOCKS3 (100 runs)
    (let ((t0 (get-internal-real-time))
          (total-states 0)
          (sol-check 0))
      (dotimes (i 100)
        (let ((res (solve-blocks3)))
          (incf total-states (getf res :states))
          (incf sol-check (getf res :solutions))))
      (let* ((t1 (get-internal-real-time))
             (dt (elapsed-ms t0 t1)))
        (format t "1. WW-BLOCKS3   (100 runs) : states=~6D | sols=~3D | total=~7,2F ms | avg=~6,3F ms~%"
                total-states sol-check dt (/ dt 100.0))))
      (force-output)

    ;; 2. QUEENS8 - First solution (100 runs)
    (let ((t0 (get-internal-real-time))
          (total-states 0))
      (dotimes (i 100)
        (let ((res (solve-queens8 nil)))
          (incf total-states (getf res :states))))
      (let* ((t1 (get-internal-real-time))
             (dt (elapsed-ms t0 t1)))
        (format t "2. WW-QUEENS8-1 (100 runs) : states=~6D | total=~7,2F ms | avg=~6,3F ms~%"
                total-states dt (/ dt 100.0))))
      (force-output)

    ;; 3. QUEENS8 - All 92 solutions (50 runs)
    (let ((t0 (get-internal-real-time))
          (total-states 0)
          (sol-check 0))
      (dotimes (i 50)
        (let ((res (solve-queens8 t)))
          (incf total-states (getf res :states))
          (incf sol-check (getf res :solutions))))
      (let* ((t1 (get-internal-real-time))
             (dt (elapsed-ms t0 t1)))
        (format t "3. WW-QUEENS8-92 (50 runs) : states=~6D | sols=~4D | total=~7,2F ms | avg=~6,3F ms~%"
                total-states sol-check dt (/ dt 50.0))))
      (force-output)

    ;; 4. HANOI (100 runs)
    (let ((t0 (get-internal-real-time))
          (total-states 0)
          (moves-check 0))
      (dotimes (i 100)
        (let ((res (solve-hanoi)))
          (incf total-states (getf res :states))
          (incf moves-check (getf res :min-moves))))
      (let* ((t1 (get-internal-real-time))
             (dt (elapsed-ms t0 t1)))
        (format t "4. WW-HANOI     (100 runs) : states=~6D | moves=~3D | total=~7,2F ms | avg=~6,3F ms~%"
                total-states moves-check dt (/ dt 100.0))))
      (force-output)

    ;; 5. TSP (200 runs)
    (let ((t0 (get-internal-real-time))
          (total-states 0)
          (dist-check 0))
      (dotimes (i 200)
        (let ((res (solve-tsp)))
          (incf total-states (getf res :states))
          (incf dist-check (getf res :best-dist))))
      (let* ((t1 (get-internal-real-time))
             (dt (elapsed-ms t0 t1)))
        (format t "5. WW-TSP       (200 runs) : states=~6D | dist=~4D | total=~7,2F ms | avg=~6,3F ms~%"
                total-states dist-check dt (/ dt 200.0))))
      (force-output)

    ;; 6. KNAPSACK (200 runs)
    (let ((t0 (get-internal-real-time))
          (total-states 0)
          (val-check 0))
      (dotimes (i 200)
        (let ((res (solve-knapsack)))
          (incf total-states (getf res :states))
          (incf val-check (getf res :best-val))))
      (let* ((t1 (get-internal-real-time))
             (dt (elapsed-ms t0 t1)))
        (format t "6. WW-KNAP      (200 runs) : states=~6D | val=~5D | total=~7,2F ms | avg=~6,3F ms~%"
                total-states val-check dt (/ dt 200.0))))
      (force-output)

    ;; 7. TRIANGLE PEG (50 runs)
    (let ((t0 (get-internal-real-time))
          (total-states 0)
          (sol-check 0))
      (dotimes (i 50)
        (let ((res (solve-triangle-peg 1)))
          (incf total-states (getf res :states))
          (incf sol-check (getf res :solutions))))
      (let* ((t1 (get-internal-real-time))
             (dt (elapsed-ms t0 t1)))
        (format t "7. WW-TRIANGLE   (50 runs) : states=~6D | sols=~3D | total=~7,2F ms | avg=~6,3F ms~%"
                total-states sol-check dt (/ dt 50.0))))
      (force-output)

    (let* ((total-t1 (get-internal-real-time))
           (total-dt (elapsed-ms total-t0 total-t1)))
      (format t "--------------------------------------------------------------------~%")
      (format t "  TOTAL SUITE EXECUTION TIME: ~7,2F ms~%" total-dt)
      (format t "====================================================================~%"))))

(run-wouldwork-suite)
