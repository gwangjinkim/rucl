;;;; Tier 4 Real-World App Stress Test:
;;;; Loads unmodified upstream Quicklisp libraries (alexandria, split-sequence,
;;;; flexi-streams, cl-ppcre), runs 10,000 simulated web/parser request cycles
;;;; with CLOS objects, hash tables, regexes, octet streams, Major GC, and (ROOM)
;;;; memory checks, plus real Bordeaux-Threads worker pool stress.

(eval-when (:compile-toplevel :load-toplevel :execute)
  (dolist (dir '("/tmp/rucl-eval/quicklisp-src/alexandria/"
                 "/tmp/rucl-eval/quicklisp-src/split-sequence/"
                 "/tmp/rucl-eval/quicklisp-src/trivial-gray-streams/"
                 "/tmp/rucl-eval/quicklisp-src/flexi-streams/"
                 "/tmp/rucl-eval/quicklisp-src/cl-ppcre/"
                 "/tmp/rucl-eval/quicklisp-src/global-vars/"
                 "/tmp/rucl-eval/quicklisp-src/trivial-features/"
                 "/tmp/rucl-eval/quicklisp-src/trivial-garbage/"
                 "/tmp/rucl-eval/quicklisp-src/bordeaux-threads/"))
    (when (probe-file dir)
      (pushnew (pathname dir) asdf:*central-registry* :test #'equal))))

(asdf:load-system :alexandria)
(asdf:load-system :split-sequence)
(asdf:load-system :flexi-streams)
(asdf:load-system :cl-ppcre)
(asdf:load-system :bordeaux-threads)

(defclass t4-request ()
  ((id :initarg :id :reader t4-req-id)
   (path :initarg :path :reader t4-req-path)
   (query :initarg :query :reader t4-req-query)))

(defclass t4-response ()
  ((status :initarg :status :reader t4-resp-status)
   (octets :initarg :octets :reader t4-resp-octets)))

(defparameter *t4-route-scanner*
  (cl-ppcre:create-scanner "^/api/v([0-9]+)/users/([a-z0-9_-]+)$"))

(defparameter *t4-session-cache* (make-hash-table :test #'equal))

(defun t4-handle-one (i)
  (let* ((user (if (zerop (mod i 2)) "alice-42" "bob-99"))
         (req (make-instance 't4-request
                             :id i
                             :path (format nil "/api/v2/users/~A" user)
                             :query "role=admin&tier=4&page=1"))
         (checksum 0))
    (multiple-value-bind (matched regs)
        (cl-ppcre:scan-to-strings *t4-route-scanner* (t4-req-path req))
      (when matched
        (let* ((parts (split-sequence:split-sequence #\& (t4-req-query req)))
               (alist (alexandria:plist-alist
                       (list :ver (aref regs 0) :user (aref regs 1) :n (length parts))))
               (flat (alexandria:flatten alist))
               (payload (format nil "~A:~A:~D"
                                (getf (list :u (aref regs 1)) :u)
                                (length flat)
                                (length (alexandria:iota 8))))
               (bytes (flexi-streams:with-output-to-sequence (out)
                        (dotimes (k (length payload))
                          (write-byte (char-code (char payload k)) out)))))
          (setf (gethash (mod i 256) *t4-session-cache*) bytes)
          (when (= (hash-table-count *t4-session-cache*) 256)
            (clrhash *t4-session-cache*))
          (let ((resp (make-instance 't4-response :status 200 :octets bytes)))
            (setq checksum (+ (t4-resp-status resp)
                              (length (t4-resp-octets resp))
                              (aref (t4-resp-octets resp) 0)))))))
    checksum))

(defun t4-run-batch (start count)
  (let ((acc 0))
    (dotimes (k count acc)
      (setq acc (logand (+ acc (t4-handle-one (+ start k))) #x3fffffff)))))

(compile 't4-handle-one)
(compile 't4-run-batch)

(defparameter *t4-total-checksum* 0)
(dotimes (epoch 5)
  (let ((part (t4-run-batch (* epoch 2000) 2000)))
    (setq *t4-total-checksum* (logand (+ *t4-total-checksum* part) #x3fffffff)))
  (let ((reclaimed (sb-ext:gc :full t)))
    (format t "EPOCH ~D ITER ~D CHECKSUM ~D RECLAIMED ~D~%"
            (1+ epoch) (* (1+ epoch) 2000) *t4-total-checksum* reclaimed)
    (room)
    (finish-output)))

;; Concurrent thread pool stress with Bordeaux-Threads + SB-CONCURRENCY mailbox
(let* ((mb (sb-concurrency:make-mailbox :name "t4-pool"))
       (threads
         (loop for w from 0 below 4
               collect (let ((wid w))
                         (bt:make-thread
                          (lambda ()
                            (let ((sum 0))
                              (dotimes (k 250)
                                (let ((m (flexi-streams:with-output-to-sequence (s)
                                           (write-byte (+ 65 (mod (+ wid k) 26)) s))))
                                  (incf sum (+ (aref m 0) (length (alexandria:iota 4))))))
                              (sb-concurrency:send-message mb sum)
                              sum))
                          :name (format nil "t4-worker-~D" w))))))
  (dolist (th threads)
    (bt:join-thread th))
  (let ((mt-sum 0))
    (dotimes (_ 4)
      (incf mt-sum (sb-concurrency:receive-message mb)))
    (format t "THREADS_OK workers=4 items=1000 checksum=~D~%" mt-sum)
    (finish-output)))
