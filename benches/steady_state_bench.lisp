;;;; Pure in-process steady-state compute benchmark suite for RUCL vs SBCL.
;;;; Excludes process startup and compilation time: all functions are compiled
;;;; and warmed up before `GET-INTERNAL-REAL-TIME` brackets compute loops.

(declaim (optimize (speed 3) (safety 1)))

(defun ss-fib (n)
  (declare (type fixnum n))
  (if (< n 2)
      n
      (+ (ss-fib (- n 1)) (ss-fib (- n 2)))))

(defun ss-tak (x y z)
  (declare (type fixnum x y z))
  (if (not (< y x))
      z
      (ss-tak (ss-tak (1- x) y z)
              (ss-tak (1- y) z x)
              (ss-tak (1- z) x y))))

(defun ss-tak-loop (iters)
  (declare (type fixnum iters))
  (let ((acc 0))
    (declare (type fixnum acc))
    (dotimes (i iters acc)
      (declare (ignore i))
      (setq acc (+ acc (ss-tak 18 12 6))))))

(defun ss-fixnum-loop (n)
  (declare (type fixnum n))
  (let ((acc 0))
    (declare (type fixnum acc))
    (dotimes (i n acc)
      (declare (type fixnum i))
      (setq acc (logand (+ acc i 7) #x3fffffff)))))

(defun ss-double-float-loop (n)
  (declare (type fixnum n))
  (let ((acc 0.0d0)
        (step 0.000125d0))
    (declare (type double-float acc step))
    (dotimes (i n (round acc))
      (declare (type fixnum i))
      (let ((d (if (zerop (logand i 1)) step (- step))))
        (declare (type double-float d))
        (setq acc (+ acc (+ 1.0d0 d)))))))

(defun ss-build-list (n)
  (declare (type fixnum n))
  (let ((lst nil))
    (dotimes (i n lst)
      (push (logand i 255) lst))))

(defun ss-cons-traverse (lst reps)
  (declare (type fixnum reps))
  (let ((acc 0))
    (declare (type fixnum acc))
    (dotimes (r reps acc)
      (declare (ignore r))
      (let ((cur lst))
        (loop while cur do
          (setq acc (logand (+ acc (the fixnum (car cur))) #x3fffffff))
          (setq cur (cdr cur)))))))

(defun ss-sieve-once (limit)
  (declare (type fixnum limit))
  (let ((flags (make-array limit :initial-element 1))
        (cnt 0))
    (declare (type fixnum cnt))
    (setf (svref flags 0) 0
          (svref flags 1) 0)
    (let ((p 2))
      (declare (type fixnum p))
      (loop while (< (* p p) limit) do
        (when (= (the fixnum (svref flags p)) 1)
          (let ((j (* p p)))
            (declare (type fixnum j))
            (loop while (< j limit) do
              (setf (svref flags j) 0)
              (setq j (+ j p)))))
        (setq p (1+ p))))
    (dotimes (i limit cnt)
      (declare (type fixnum i))
      (when (= (the fixnum (svref flags i)) 1)
        (setq cnt (1+ cnt))))))

(defun ss-vector-sieve (limit reps)
  (declare (type fixnum limit reps))
  (let ((total 0))
    (declare (type fixnum total))
    (dotimes (r reps total)
      (declare (ignore r))
      (setq total (+ total (ss-sieve-once limit))))))

(defun ss-hash-bench (n)
  (declare (type fixnum n))
  (let ((ht (make-hash-table :test #'eql))
        (acc 0))
    (declare (type fixnum acc))
    (dotimes (i n)
      (declare (type fixnum i))
      (setf (gethash i ht) (logand (+ (* i 3) 1) #x3fffffff)))
    (dotimes (i n acc)
      (declare (type fixnum i))
      (let ((v (gethash i ht)))
        (when v
          (setq acc (logand (+ acc (the fixnum v)) #x3fffffff)))))))

(defclass ss-box ()
  ((val :initarg :val :accessor ss-box-val)))

(defclass ss-box-double (ss-box) ())

(defgeneric ss-step (obj x))

(defmethod ss-step ((obj ss-box) x)
  (+ (the fixnum (ss-box-val obj)) (the fixnum x)))

(defmethod ss-step ((obj ss-box-double) x)
  (+ (* 2 (the fixnum (ss-box-val obj))) (the fixnum x)))

(defun ss-clos-loop (n)
  (declare (type fixnum n))
  (let ((a (make-instance 'ss-box :val 3))
        (b (make-instance 'ss-box-double :val 5))
        (acc 0))
    (declare (type fixnum acc))
    (dotimes (i n acc)
      (declare (type fixnum i))
      (let ((delta (if (zerop (logand i 1))
                       (ss-step a 1)
                       (ss-step b 2))))
        (declare (type fixnum delta))
        (setq acc (logand (+ acc delta) #x3fffffff))))))

(dolist (fn '(ss-fib ss-tak ss-tak-loop ss-fixnum-loop ss-double-float-loop
              ss-build-list ss-cons-traverse ss-sieve-once ss-vector-sieve
              ss-hash-bench ss-clos-loop))
  (compile fn))

(defparameter *ss-list-50k* (ss-build-list 50000))

;; Warmup so JIT tiering / CPU caches are initialized before timing
(ss-fib 20)
(ss-tak-loop 5)
(ss-fixnum-loop 100000)
(ss-double-float-loop 100000)
(ss-cons-traverse *ss-list-50k* 2)
(ss-vector-sieve 10000 2)
(ss-hash-bench 5000)
(ss-clos-loop 10000)

(defun ss-measure (name thunk)
  (let* ((t0 (get-internal-real-time))
         (res (funcall thunk))
         (t1 (get-internal-real-time))
         (ms (* 1000.0d0
                (/ (float (- t1 t0) 1.0d0)
                   (float internal-time-units-per-second 1.0d0)))))
    (format t "BENCH ~A ~,3F ~A~%" name ms res)
    (finish-output)))

(ss-measure "FIB-35"            (lambda () (ss-fib 35)))
(ss-measure "TAK-200"           (lambda () (ss-tak-loop 200)))
(ss-measure "FIXNUM-LOOP-50M"   (lambda () (ss-fixnum-loop 50000000)))
(ss-measure "DFLOAT-LOOP-20M"   (lambda () (ss-double-float-loop 20000000)))
(ss-measure "CONS-TRAV-5M"      (lambda () (ss-cons-traverse *ss-list-50k* 100)))
(ss-measure "VECTOR-SIEVE-100K" (lambda () (ss-vector-sieve 100000 10)))
(ss-measure "HASH-TABLE-100K"   (lambda () (ss-hash-bench 100000)))
(ss-measure "CLOS-DISPATCH-500K"(lambda () (ss-clos-loop 500000)))
