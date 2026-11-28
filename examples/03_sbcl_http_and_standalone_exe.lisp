;;; Flagship Demo 3: SBCL Ecosystem Concurrency, UTF-8 Octets & Loopback Sockets
;;;
;;; Run directly:
;;;   ./target/release/rucl examples/03_sbcl_http_and_standalone_exe.lisp
;;;
;;; Package into a standalone executable with:
;;;   ./target/release/rucl -e '(defun main () (format t "Hello from RUCL binary!~%")) (sb-ext:save-lisp-and-die "/tmp/hello-rucl" :toplevel #'\''main :executable t)'

(format t "=== RUCL SBCL Ecosystem & OS Integration Demo ===~%")

;; 1. UTF-8 Babel / SB-EXT octets roundtrip
(let* ((msg "RUCL λ Ready")
       (bytes (sb-ext:string-to-octets msg :external-format :utf-8))
       (back (sb-ext:octets-to-string bytes :external-format :utf-8)))
  (format t "1. UTF-8 roundtrip (~D bytes): ~A~%" (length bytes) back))

;; 2. Real OS thread + mailbox via SB-THREAD & SB-CONCURRENCY
(let* ((mb (sb-concurrency:make-mailbox :name "work-queue"))
       (th (sb-thread:make-thread
            (lambda ()
              (sb-concurrency:send-message mb (* 6 7))
              :done)
            :name "demo-worker")))
  (sb-thread:join-thread th)
  (format t "2. OS thread mailbox result  : ~D~%" (sb-concurrency:receive-message mb)))

;; 3. SB-BSD-SOCKETS loopback TCP check (handles restricted sandboxes gracefully)
(let ((sock-status
        (handler-case
            (let ((srv (make-instance 'sb-bsd-sockets:inet-socket :type :stream :protocol :tcp)))
              (setf (sb-bsd-sockets:sockopt-reuse-address srv) t)
              (sb-bsd-sockets:socket-bind srv #(127 0 0 1) 0)
              (sb-bsd-sockets:socket-listen srv 2)
              (multiple-value-bind (ip port) (sb-bsd-sockets:socket-name srv)
                (declare (ignore ip))
                (let ((cli (make-instance 'sb-bsd-sockets:inet-socket :type :stream :protocol :tcp)))
                  (sb-bsd-sockets:socket-connect cli #(127 0 0 1) port)
                  (let* ((peer (sb-bsd-sockets:socket-accept srv))
                         (cs (sb-bsd-sockets:socket-make-stream cli :input t :output t))
                         (ps (sb-bsd-sockets:socket-make-stream peer :input t :output t)))
                    (write-line "PING" cs)
                    (force-output cs)
                    (let ((req (read-line ps)))
                      (write-line "HTTP/1.1 200 OK" ps)
                      (force-output ps)
                      (let ((resp (read-line cs)))
                        (close cs)
                        (close ps)
                        (sb-bsd-sockets:socket-close cli)
                        (sb-bsd-sockets:socket-close srv)
                        (format nil "~A -> ~A" req resp)))))))
          (error (c)
            (format nil "sandboxed (~A)" c)))))
  (format t "3. Loopback TCP exchange     : ~A~%" sock-status))
