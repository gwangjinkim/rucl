#!/usr/bin/env python3
"""Tier 5 End-to-End Live Emacs --batch Slynk Wire-Protocol Verification."""

import os
import re
import subprocess
import sys
import tempfile

REPO_ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
RUCL_BIN = os.path.join(REPO_ROOT, "target", "release", "rucl")
EMACS_BIN = "/opt/homebrew/bin/emacs"

ELISP_CLIENT = r'''
(defun rucl-slynk-send (proc form)
  (let* ((payload (encode-coding-string (concat form "\n") 'utf-8))
         (hdr (format "%06x" (string-bytes payload))))
    (process-send-string proc (concat hdr payload))))

(defun rucl-slynk-wait-packet (proc &optional timeout-secs)
  (let ((deadline (+ (float-time) (or timeout-secs 5.0)))
        (pkt nil))
    (while (and (null pkt) (< (float-time) deadline))
      (accept-process-output proc 0.05)
      (with-current-buffer (process-buffer proc)
        (goto-char (point-min))
        (when (>= (buffer-size) 6)
          (let* ((hex (buffer-substring-no-properties 1 7))
                 (len (string-to-number hex 16)))
            (when (>= (string-bytes (buffer-substring-no-properties 7 (point-max))) len)
              (let ((raw (decode-coding-string
                          (with-current-buffer (process-buffer proc)
                            (let ((s (encode-coding-string
                                      (buffer-substring-no-properties 7 (point-max)) 'utf-8)))
                              (substring s 0 len)))
                          'utf-8)))
                ;; Delete consumed 6 header chars + decoded payload length
                (goto-char 7)
                (forward-char (length raw))
                (delete-region (point-min) (point))
                (setq pkt (car (read-from-string raw)))))))))
    (unless pkt
      (error "Timeout waiting for Slynk packet"))
    pkt))

(defun rucl-slynk-wait-for (proc pred &optional timeout-secs)
  (let ((deadline (+ (float-time) (or timeout-secs 5.0)))
        (match nil)
        (seen nil))
    (while (and (null match) (< (float-time) deadline))
      (let ((p (rucl-slynk-wait-packet proc 2.0)))
        (push p seen)
        (when (funcall pred p)
          (setq match p))))
    (unless match
      (error "Packet predicate not satisfied; seen=%S" (nreverse seen)))
    (list match (nreverse seen))))

(defun rucl-slynk-rex (proc form &optional id)
  (let ((req-id (or id 1)))
    (rucl-slynk-send proc (format "(:emacs-rex %s \"CL-USER\" t %d)" form req-id))
    (car (rucl-slynk-wait-for
          proc
          (lambda (p) (and (listp p) (eq (car p) :return) (equal (nth 2 p) req-id)))))))

(let* ((port (string-to-number (getenv "RUCL_SLYNK_PORT")))
       (buf (generate-new-buffer " *rucl-slynk*"))
       (proc (open-network-stream "rucl-slynk" buf "127.0.0.1" port)))
  (unwind-protect
      (progn
        ;; 1. connection-info
        (let* ((r1 (rucl-slynk-rex proc "(slynk:connection-info)" 1))
               (ok1 (nth 1 (nth 1 r1)))
               (impl (plist-get ok1 :lisp-implementation)))
          (unless (and (eq (car (nth 1 r1)) :ok)
                       (equal (plist-get impl :name) "RUCL"))
            (error "connection-info mismatch: %S" r1))
          (princ (format "SLYNK_CONNECT_OK name=%s version=%s\n"
                         (plist-get impl :name)
                         (plist-get ok1 :version))))

        ;; 2. compile-string-for-emacs (defines function with tracked source location & local var)
        (let* ((code "(defun slynk-boom (x) (let ((y (+ x 10))) (error \"boom-at-~D\" y)))")
               (r2 (rucl-slynk-rex
                    proc
                    (format "(slynk:compile-string-for-emacs %S \"test.lisp\" 1 \"test.lisp\" nil)" code)
                    2))
               (cr (nth 1 (nth 1 r2))))
          (unless (and (eq (car (nth 1 r2)) :ok)
                       (eq (car cr) :compilation-result)
                       (eq (nth 2 cr) t))
            (error "compile-string failed: %S" r2))
          (princ "SLYNK_COMPILE_OK\n"))

        ;; 3. Trigger debugger via interactive-eval
        (rucl-slynk-send proc "(:emacs-rex (slynk:interactive-eval \"(slynk-boom 5)\") \"CL-USER\" t 3)")
        (let ((dbg (car (rucl-slynk-wait-for
                         proc
                         (lambda (p) (and (listp p) (eq (car p) :debug)))))))
          (princ (format "SLYNK_DEBUG_ENTER_OK level=%S\n" (nth 2 dbg))))

        ;; 4. Backtrace inside debugger
        (let* ((bt-ret (rucl-slynk-rex proc "(slynk:backtrace 0 10)" 4))
               (frames (nth 1 (nth 1 bt-ret))))
          (unless (and (eq (car (nth 1 bt-ret)) :ok)
                       (consp frames)
                       (cl-some (lambda (f) (string-match-p "SLYNK-BOOM" (cadr f))) frames))
            (error "backtrace missing SLYNK-BOOM: %S" bt-ret))
          (princ (format "SLYNK_BACKTRACE_OK frames=%d\n" (length frames)))

          ;; Find frame index for SLYNK-BOOM
          (let* ((boom-frame (cl-find-if (lambda (f) (string-match-p "SLYNK-BOOM" (cadr f))) frames))
                 (fidx (car boom-frame)))
            ;; 5. frame-locals-and-catch-tags
            (let* ((fl-ret (rucl-slynk-rex proc (format "(slynk:frame-locals-and-catch-tags %d)" fidx) 5))
                   (locals (car (nth 1 (nth 1 fl-ret)))))
              (unless (and (eq (car (nth 1 fl-ret)) :ok)
                           (cl-some (lambda (l) (and (equal (plist-get l :name) "X")
                                                     (equal (plist-get l :value) "5")))
                                    locals))
                (error "frame-locals missing X=5: %S" fl-ret))
              (princ (format "SLYNK_FRAME_LOCALS_OK fidx=%d\n" fidx)))

            ;; 6. eval-string-in-frame
            (let* ((ev-ret (rucl-slynk-rex proc (format "(slynk:eval-string-in-frame \"(+ x y)\" %d)" fidx) 6)))
              (unless (and (eq (car (nth 1 ev-ret)) :ok)
                           (equal (nth 1 (nth 1 ev-ret)) "20"))
                (error "eval-string-in-frame expected \"20\", got: %S" ev-ret))
              (princ (format "SLYNK_EVAL_IN_FRAME_OK val=%s\n" (nth 1 (nth 1 ev-ret)))))))

        ;; 7. throw-to-toplevel & recovery check
        (let ((abort-ret (rucl-slynk-rex proc "(slynk:throw-to-toplevel)" 7)))
          (unless (eq (car (nth 1 abort-ret)) :ok)
            (error "throw-to-toplevel failed: %S" abort-ret)))
        (rucl-slynk-wait-for proc (lambda (p) (and (listp p) (eq (car p) :debug-return))))
        (rucl-slynk-wait-for proc (lambda (p) (and (listp p) (eq (car p) :return) (equal (nth 2 p) 3))))
        (let ((r8 (rucl-slynk-rex proc "(slynk:interactive-eval \"(+ 40 2)\")" 8)))
          (unless (and (eq (car (nth 1 r8)) :ok) (equal (nth 1 (nth 1 r8)) "42"))
            (error "post-abort recovery failed: %S" r8))
          (princ "SLYNK_RECOVERY_OK val=42\n"))

        ;; 8. macroexpand-1 and find-definitions-for-emacs
        (let ((r9 (rucl-slynk-rex proc "(slynk:macroexpand-1 \"(when t 1)\")" 9)))
          (unless (and (eq (car (nth 1 r9)) :ok)
                       (string-match-p "IF" (nth 1 (nth 1 r9))))
            (error "macroexpand-1 unexpected: %S" r9))
          (princ (format "SLYNK_MACROEXPAND_OK form=%s\n" (nth 1 (nth 1 r9)))))
        (let ((r10 (rucl-slynk-rex proc "(slynk:find-definitions-for-emacs \"slynk-boom\")" 10)))
          (unless (and (eq (car (nth 1 r10)) :ok) (consp (nth 1 (nth 1 r10))))
            (error "find-definitions-for-emacs failed: %S" r10))
          (princ "SLYNK_XREF_OK\n")))
    (delete-process proc)
    (kill-buffer buf)))
'''


def main():
    assert os.path.exists(RUCL_BIN), f"Missing binary: {RUCL_BIN}"
    assert os.path.exists(EMACS_BIN), f"Missing emacs: {EMACS_BIN}"

    srv = subprocess.Popen(
        [RUCL_BIN, "--slynk", "0"],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    port = None
    try:
        while True:
            line = srv.stderr.readline()
            if line == "":
                raise RuntimeError(f"rucl --slynk exited unexpectedly rc={srv.poll()}")
            m = re.search(r"listening on [^:]+:(\d+)", line)
            if m:
                port = int(m.group(1))
                break
        with tempfile.NamedTemporaryFile("w", suffix=".el", delete=False) as tf:
            tf.write(ELISP_CLIENT)
            el_path = tf.name
        try:
            env = dict(os.environ)
            env["RUCL_SLYNK_PORT"] = str(port)
            ep = subprocess.run(
                [EMACS_BIN, "--batch", "--eval", "(require 'cl-lib)", "-l", el_path],
                env=env,
                capture_output=True,
                text=True,
                timeout=30,
            )
            print(ep.stdout.strip())
            if ep.stderr.strip():
                print("EMACS STDERR:", ep.stderr.strip())
            assert ep.returncode == 0, f"Emacs client failed rc={ep.returncode}"
            for marker in (
                "SLYNK_CONNECT_OK",
                "SLYNK_COMPILE_OK",
                "SLYNK_DEBUG_ENTER_OK",
                "SLYNK_BACKTRACE_OK",
                "SLYNK_FRAME_LOCALS_OK",
                "SLYNK_EVAL_IN_FRAME_OK",
                "SLYNK_RECOVERY_OK",
                "SLYNK_MACROEXPAND_OK",
                "SLYNK_XREF_OK",
            ):
                assert marker in ep.stdout, f"Missing marker {marker}"
        finally:
            os.unlink(el_path)
    finally:
        srv.terminate()
        try:
            srv.wait(timeout=5)
        except subprocess.TimeoutExpired:
            srv.kill()


if __name__ == "__main__":
    main()
