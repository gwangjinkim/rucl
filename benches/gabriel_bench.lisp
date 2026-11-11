;;; RUCL Gabriel & ANSI Common Lisp Benchmark Suite (`benches/gabriel_bench.lisp`)
;;; Run with: `./target/release/rucl benches/gabriel_bench.lisp`

(defun tak (x y z)
  (if (<= x y)
      z
      (tak (tak (- x 1) y z)
           (tak (- y 1) z x)
           (tak (- z 1) x y))))

(compile 'tak)

(defun fib (n)
  (if (<= n 1)
      n
      (+ (fib (- n 1)) (fib (- n 2)))))

(compile 'fib)

(defun harmonic-partial (n)
  (let ((acc 0))
    (dotimes (i n acc)
      (setq acc (+ acc (/ 1 (+ i 1)))))))

(format t "=== RUCL Common Lisp Benchmark Suite ===~%")
(format t "1. Gabriel TAK(18, 12, 6) [63,609 calls, Tier-1 Bytecode] => ~D~%" (tak 18 12 6))
(format t "2. Fibonacci(25)          [242,785 calls, Tier-1 Bytecode] => ~D~%" (fib 25))
(format t "3. Exact Rational Harmonic Sum H_15                        => ~A~%" (harmonic-partial 15))
(format t "4. Bignum 2^120                                            => ~D~%" (expt 2 120))
