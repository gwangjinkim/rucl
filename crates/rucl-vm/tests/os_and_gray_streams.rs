use rucl_vm::Vm;

#[test]
fn sb_ext_run_program_uiop_octets_and_atomic_macros() {
    let mut vm = Vm::new();

    // 1. SB-EXT:RUN-PROGRAM with :output :stream + READ-LINE + process accessors
    let echo_res = vm
        .eval_str(
            r#"(let ((proc (sb-ext:run-program "echo" '("hello" "rucl-os") :search t :output :stream)))
                 (unwind-protect
                      (let ((line (read-line (sb-ext:process-output proc))))
                        (list (sb-ext:process-p proc)
                              (> (sb-ext:process-pid proc) 0)
                              (sb-ext:process-status proc)
                              (sb-ext:process-exit-code proc)
                              line))
                   (sb-ext:process-close proc)))"#,
        )
        .unwrap();
    assert_eq!(vm.heap.prin1(echo_res), "(T T :EXITED 0 \"hello rucl-os\")");

    // 2. SB-EXT:RUN-PROGRAM piping :input string-stream into `cat` with :wait nil + PROCESS-WAIT
    let cat_res = vm
        .eval_str(
            r#"(let* ((in-s (make-string-input-stream "pipe-line-1\npipe-line-2\n"))
                      (proc (sb-ext:run-program "cat" nil :search t :input in-s :output :stream :wait nil)))
                 (unwind-protect
                      (progn
                        (sb-ext:process-wait proc)
                        (let* ((out (sb-ext:process-output proc))
                               (l1 (read-line out))
                               (l2 (read-line out)))
                          (list (sb-ext:process-exit-code proc) l1 l2)))
                   (sb-ext:process-close proc)))"#,
        )
        .unwrap();
    assert_eq!(
        vm.heap.prin1(cat_res),
        "(0 \"pipe-line-1\" \"pipe-line-2\")"
    );

    // 3. UIOP:RUN-PROGRAM + octets UTF-8 + DEFGLOBAL/TRULY-THE/atomic ops
    let uiop_res = vm
        .eval_str(
            r#"(progn
                 (sb-ext:defglobal *global-ctr* 10)
                 (multiple-value-bind (out err code)
                     (uiop:run-program '("sh" "-c" "printf 'alpha-beta'; echo err-msg >&2; exit 3")
                                       :output :string :error-output :string :ignore-error-status t)
                   (let* ((octs (sb-ext:string-to-octets "héllo"))
                          (back (sb-ext:octets-to-string octs))
                          (old (sb-ext:compare-and-swap (symbol-value '*global-ctr*) 10 20))
                          (incd (sb-ext:atomic-incf *global-ctr* 5))
                          (st (list 'b)))
                     (sb-ext:atomic-push 'a st)
                     (list out (search "err-msg" err) code back old incd
                           (sb-ext:truly-the cons st)
                           (sb-ext:native-namestring "/tmp/demo.lisp")))))"#,
        )
        .unwrap();
    assert_eq!(
        vm.heap.prin1(uiop_res),
        "(\"alpha-beta\" 0 3 \"héllo\" 10 25 (A B) \"/tmp/demo.lisp\")"
    );
}

#[test]
fn sb_posix_filesystem_stat_symlink_dir_and_errors() {
    let mut vm = Vm::new();
    let tmp = std::env::temp_dir().join(format!("rucl_posix_test_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let tmp_s = tmp.to_string_lossy().replace('\\', "\\\\").replace('"', "\\\"");

    let code = format!(
        r#"(let* ((root "{tmp_s}")
                  (sub (concatenate 'string root "/sub"))
                  (f1 (concatenate 'string sub "/a.txt"))
                  (f2 (concatenate 'string sub "/b.txt"))
                  (lnk (concatenate 'string sub "/b-link.txt")))
             (sb-posix:mkdir root #o755)
             (sb-posix:mkdir sub #o755)
             (with-open-file (out f1 :direction :output :if-exists :supersede)
               (write-string "hello-posix" out))
             (sb-posix:rename f1 f2)
             (sb-posix:symlink f2 lnk)
             (let* ((st-dir (sb-posix:stat sub))
                    (st-file (sb-posix:stat f2))
                    (st-lnk (sb-posix:lstat lnk))
                    (dh (sb-posix:opendir sub))
                    (entries nil))
               (loop for name = (sb-posix:readdir dh)
                     while name do (push name entries))
               (sb-posix:closedir dh)
               (let ((missing-errno
                       (handler-case (progn (sb-posix:stat (concatenate 'string root "/no-such-file")) nil)
                         (sb-posix:syscall-error (c) (sb-posix:syscall-errno c))))
                     (link-target (sb-posix:readlink lnk)))
                 (sb-posix:unlink lnk)
                 (sb-posix:unlink f2)
                 (sb-posix:rmdir sub)
                 (sb-posix:rmdir root)
                 (list (sb-posix:s-isdir (sb-posix:stat-mode st-dir))
                       (sb-posix:s-isreg (sb-posix:stat-mode st-file))
                       (= (sb-posix:stat-size st-file) 11)
                       (sb-posix:s-islnk (sb-posix:stat-mode st-lnk))
                       (not (null (search "b.txt" link-target)))
                       (not (null (member "b.txt" entries :test #'string=)))
                       (integerp missing-errno)
                       (> (sb-posix:getpid) 0)
                       (stringp (sb-posix:getcwd))))))"#
    );
    let res = vm.eval_str(&code).unwrap();
    assert_eq!(vm.heap.prin1(res), "(T T T T T T T T T)");
}

#[test]
fn sb_bsd_sockets_and_fd_stream_tcp_echo_or_sandbox_fallback() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            r#"(let* ((addr (sb-bsd-sockets:make-inet-address "127.0.0.1"))
                      (host (sb-bsd-sockets:get-host-by-name "127.0.0.1"))
                      (srv (make-instance 'sb-bsd-sockets:inet-socket :type :stream :protocol :tcp)))
                 (setf (sb-bsd-sockets:sockopt-reuse-address srv) t)
                 (let ((open-before (sb-bsd-sockets:socket-open-p srv))
                       (io-ok
                         (handler-case
                             (progn
                               (sb-bsd-sockets:socket-bind srv addr 0)
                               (sb-bsd-sockets:socket-listen srv 4)
                               (multiple-value-bind (bound-ip bound-port) (sb-bsd-sockets:socket-name srv)
                                 (let ((cli (make-instance 'sb-bsd-sockets:inet-socket :type :stream :protocol :tcp)))
                                   (sb-bsd-sockets:socket-connect cli bound-ip bound-port)
                                   (let* ((peer (sb-bsd-sockets:socket-accept srv))
                                          (cs (sb-bsd-sockets:socket-make-stream cli :input t :output t))
                                          (ps (sb-bsd-sockets:socket-make-stream peer :input t :output t)))
                                     (write-line "ping-rucl" cs)
                                     (force-output cs)
                                     (let ((got (read-line ps)))
                                       (write-line "pong-rucl" ps)
                                       (force-output ps)
                                       (let ((back (read-line cs)))
                                         (close cs)
                                         (close ps)
                                         (sb-bsd-sockets:socket-close cli)
                                         (list :tcp (equalp bound-ip #(127 0 0 1)) (> bound-port 0) got back)))))))
                           (error (c)
                             ;; In sandboxed macOS CI, bind/connect may return EPERM; accept that gracefully.
                             (if (or (search "ermission" (princ-to-string c))
                                     (search "denied" (princ-to-string c))
                                     (search "operation not permitted" (string-downcase (princ-to-string c))))
                                 '(:sandbox-denied)
                                 (error c))))))
                   (sb-bsd-sockets:socket-close srv)
                   (list (equalp addr #(127 0 0 1))
                         (equalp (sb-bsd-sockets:host-ent-address host) #(127 0 0 1))
                         (consp (sb-bsd-sockets:host-ent-addresses host))
                         open-before
                         (sb-bsd-sockets:socket-open-p srv)
                         (first io-ok))))"#,
        )
        .unwrap();
    let s = vm.heap.prin1(res);
    assert!(
        s == "(T T T T NIL :TCP)" || s == "(T T T T NIL :SANDBOX-DENIED)",
        "unexpected socket result: {s}"
    );
}

#[test]
fn sb_gray_character_and_binary_streams_dispatch_through_cl_io() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            r#"(progn
                 (defclass upcase-out-stream (sb-gray:fundamental-character-output-stream)
                   ((buf :initform (make-string-output-stream) :accessor stream-buf)
                    (open-p :initform t :accessor stream-open-flag)))
                 (defmethod sb-gray:stream-write-char ((s upcase-out-stream) ch)
                   (write-char (char-upcase ch) (stream-buf s))
                   ch)
                 (defmethod close ((s upcase-out-stream) &key abort)
                   (declare (ignore abort))
                   (setf (stream-open-flag s) nil)
                   t)
                 (defmethod open-stream-p ((s upcase-out-stream))
                   (stream-open-flag s))

                 (defclass list-in-stream (sb-gray:fundamental-character-input-stream)
                   ((chars :initarg :chars :accessor in-chars)
                    (unread :initform nil :accessor in-unread)))
                 (defun make-list-in-stream (str)
                   (make-instance 'list-in-stream :chars (coerce str 'list)))
                 (defmethod sb-gray:stream-read-char ((s list-in-stream))
                   (cond
                     ((in-unread s) (pop (in-unread s)))
                     ((in-chars s) (pop (in-chars s)))
                     (t :eof)))
                 (defmethod sb-gray:stream-unread-char ((s list-in-stream) ch)
                   (push ch (in-unread s))
                   nil)
                 (defmethod sb-gray:stream-listen ((s list-in-stream))
                   (not (null (or (in-unread s) (in-chars s)))))

                 (defclass vec-bin-stream (sb-gray:fundamental-binary-output-stream
                                           sb-gray:fundamental-binary-input-stream)
                   ((bytes :initform nil :accessor bin-bytes)))
                 (defmethod sb-gray:stream-write-byte ((s vec-bin-stream) b)
                   (setf (bin-bytes s) (append (bin-bytes s) (list b)))
                   b)
                 (defmethod sb-gray:stream-read-byte ((s vec-bin-stream))
                   (if (bin-bytes s) (pop (bin-bytes s)) :eof))

                 (let ((os (make-instance 'upcase-out-stream))
                       (is (make-list-in-stream "  abc\n42"))
                       (bs (make-instance 'vec-bin-stream)))
                   (format os "hi ~A" "gray")
                   (write-line "!" os)
                   (let ((out-txt (get-output-stream-string (stream-buf os)))
                         (was-open (open-stream-p os)))
                     (close os)
                     (let* ((c1 (peek-char t is))
                            (c2 (read-char is)))
                       (unread-char c2 is)
                       (let ((l1 (read-line is))
                             (n1 (read is))
                             (b1 (progn (write-byte 65 bs) (write-byte 66 bs) (read-byte bs)))
                             (b2 (read-byte bs))
                             (beof (read-byte bs nil :done)))
                         (list (streamp os)
                               (output-stream-p os)
                               was-open
                               (open-stream-p os)
                               out-txt
                               (input-stream-p is)
                               c1 c2 l1 n1
                               b1 b2 beof))))))"#,
        )
        .unwrap();
    assert_eq!(
        vm.heap.prin1(res),
        "(T T T NIL \"HI GRAY!\n\" T #\\a #\\a \"abc\" 42 65 66 :DONE)"
    );
}
