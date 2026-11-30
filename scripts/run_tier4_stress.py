#!/usr/bin/env python3
"""Run Tier 4 real-world Quicklisp + Major GC + concurrency stress test."""

import os
import re
import subprocess
import sys
import tempfile
import time

REPO_ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
RUCL_BIN = os.path.join(REPO_ROOT, "target", "release", "rucl")
STRESS_LISP = os.path.join(REPO_ROOT, "benches", "tier4_stress_app.lisp")
QL_SRC = "/tmp/rucl-eval/quicklisp-src"


def clean_fasls():
    for root, _, files in os.walk(QL_SRC):
        for fn in files:
            if fn.endswith(".fasl"):
                os.unlink(os.path.join(root, fn))


def get_rss_kb(pid):
    try:
        out = subprocess.check_output(["ps", "-o", "rss=", "-p", str(pid)], text=True)
        return int(out.strip())
    except Exception:
        return None


def run_stress():
    clean_fasls()
    t0 = time.monotonic()
    proc = subprocess.Popen(
        [RUCL_BIN, STRESS_LISP],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    peak_rss_kb = 0
    lines = []
    while True:
        rss = get_rss_kb(proc.pid)
        if rss:
            peak_rss_kb = max(peak_rss_kb, rss)
        line = proc.stdout.readline()
        if line == "" and proc.poll() is not None:
            break
        if line:
            lines.append(line.rstrip("\n"))
    err = proc.stderr.read()
    rc = proc.wait(timeout=120)
    dt = time.monotonic() - t0
    out_text = "\n".join(lines)
    print(f"Elapsed: {dt:.2f}s | Exit: {rc} | Peak RSS: {peak_rss_kb / 1024.0:.1f} MB")
    if err.strip():
        print("STDERR:", err.strip())
    print("\n--- Stress Epochs & ROOM Snapshots ---")
    for line in lines:
        if any(k in line for k in ("EPOCH ", "Cons cells", "Vectors/Strings", "Heap Numbers", "Instances/CLOS", "Hash Tables", "Collections", "THREADS_OK")):
            print(line)
    epochs = [m for m in re.finditer(r"EPOCH (\d+) ITER (\d+) CHECKSUM (\d+) RECLAIMED (\d+)", out_text)]
    assert rc == 0, f"tier4 failed rc={rc}"
    assert len(epochs) == 5, f"expected 5 epochs, got {len(epochs)}"
    assert "THREADS_OK" in out_text, "missing THREADS_OK"


def run_http():
    http_code = """
(handler-case
    (let ((srv (make-instance 'sb-bsd-sockets:inet-socket :type :stream :protocol :tcp))
          (ok 0))
      (setf (sb-bsd-sockets:sockopt-reuse-address srv) t)
      (sb-bsd-sockets:socket-bind srv #(127 0 0 1) 0)
      (sb-bsd-sockets:socket-listen srv 16)
      (multiple-value-bind (ip port) (sb-bsd-sockets:socket-name srv)
        (declare (ignore ip))
        (dotimes (i 200)
          (let ((cli (make-instance 'sb-bsd-sockets:inet-socket :type :stream :protocol :tcp)))
            (sb-bsd-sockets:socket-connect cli #(127 0 0 1) port)
            (let* ((peer (sb-bsd-sockets:socket-accept srv))
                   (cs (sb-bsd-sockets:socket-make-stream cli :input t :output t))
                   (ps (sb-bsd-sockets:socket-make-stream peer :input t :output t)))
              (write-line "GET /health HTTP/1.1" cs)
              (force-output cs)
              (let ((req (read-line ps)))
                (write-line "HTTP/1.1 200 OK" ps)
                (force-output ps)
                (let ((resp (read-line cs)))
                  (when (and (string= req "GET /health HTTP/1.1")
                             (string= resp "HTTP/1.1 200 OK"))
                    (incf ok))))
              (close cs)
              (close ps)
              (sb-bsd-sockets:socket-close cli)
              (sb-bsd-sockets:socket-close peer))))
        (sb-bsd-sockets:socket-close srv)
        (format t "HTTP_LOOPBACK_OK count=~D~%" ok)))
  (error (e)
    (format t "HTTP_LOOPBACK_ERR ~A: ~A~%" (type-of e) e)))
"""
    with tempfile.NamedTemporaryFile("w", suffix=".lisp", delete=False) as tf:
        tf.write(http_code)
        hp = tf.name
    try:
        hproc = subprocess.run([RUCL_BIN, hp], capture_output=True, text=True, timeout=30)
        print("\n--- Loopback TCP HTTP Stress (200 requests) ---")
        print(hproc.stdout.strip(), hproc.stderr.strip())
        assert hproc.returncode == 0, f"http failed rc={hproc.returncode}"
        assert "HTTP_LOOPBACK_OK count=200" in hproc.stdout, hproc.stdout
    finally:
        os.unlink(hp)


def main():
    mode = sys.argv[1] if len(sys.argv) > 1 else "--all"
    if mode in ("--stress", "--all"):
        run_stress()
    if mode in ("--http", "--all"):
        run_http()


if __name__ == "__main__":
    main()
