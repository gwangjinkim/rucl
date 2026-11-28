;;; Flagship Demo 1: Human CLISP+SLY Debugger, Compiler Elaboration & Restarts
;;;
;;; Run directly:
;;;   ./target/release/rucl examples/01_human_debugger_demo.lisp
;;;
;;; Interactive REPL Debugger Cheat Sheet (`./target/release/rucl`):
;;;   :bt            -> readable CLISP-style backtrace with source snippets
;;;   :l             -> show local variables & captured cells in current frame
;;;   :in <form>     -> evaluate Lisp inside the paused stack frame
;;;   :r <name|idx>  -> invoke an active ANSI restart (ABORT, USE-VALUE, RETRY, ...)
;;;   :back / :fwd   -> scrub execution timeline backward / forward in time
;;;   :why <sym>     -> reverse watchpoint finding the exact step that mutated <sym>
;;;   :fork / :diff  -> CoW branch world snapshot and inspect changes
;;;   :slynk [4005]  -> start live Slynk/Swank TCP server for Emacs SLY / SLIME

(declaim (ftype (function ((integer 0 1000) (integer 0 1000)) (integer 0 2000)) safe-add))
(defun safe-add (a b)
  (declare (optimize (speed 3)) (type (integer 0 1000) a b))
  (+ a b))

(defun generic-add (a b)
  (declare (optimize (speed 3)))
  (+ a b))

(defun compute-ratio (num denom)
  (restart-case (/ num denom)
    (use-value (replacement)
      :report "Supply a fallback ratio value"
      replacement)
    (retry-nonzero (new-denom)
      :report "Retry division with a non-zero denominator"
      (/ num new-denom))))

(let ((recovered
        (handler-bind ((division-by-zero
                         (lambda (c)
                           (declare (ignore c))
                           (invoke-restart 'retry-nonzero 2))))
          (compute-ratio 84 0))))
  (format t "=== RUCL Human Debugger & Compiler Elaboration Demo ===~%")
  (format t "1. Inferred return type of SAFE-ADD : ~A~%" (rucl-ext:inferred-type 'safe-add))
  (format t "2. SAFE-ADD(20, 22)                  : ~D~%" (safe-add 20 22))
  (format t "3. Compiler note for GENERIC-ADD     :~%~A" (rucl-ext:compiler-notes 'generic-add))
  (format t "4. Restart-recovered result          : ~D~%" recovered))
