#!/usr/bin/env python3
"""Compare RUCL vs SBCL on real-world Quicklisp library & application workloads."""

import os
import shutil
import statistics
import subprocess
import sys
import tempfile
import time

REPO_ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
RUCL_BIN = os.environ.get("RUCL_BIN", os.path.join(REPO_ROOT, "target", "release", "rucl"))
SBCL_BIN = shutil.which("sbcl")
QL_SRC = os.environ.get("QL_SRC", "/tmp/rucl-eval/quicklisp-src")

REGISTRY_SETUP = """
(dolist (dir (list {dirs}))
  (push dir asdf:*central-registry*))
""".strip()


def central_dirs_lisp():
    dirs = []
    for name in sorted(os.listdir(QL_SRC)):
        p = os.path.join(QL_SRC, name)
        if os.path.isdir(p):
            dirs.append(f'#P"{p}/"')
    return " ".join(dirs)


def run_lisp(bin_path, is_sbcl, expr, fasl_cache=None):
    env = os.environ.copy()
    if fasl_cache is not None:
        env["ASDF_OUTPUT_TRANSLATIONS"] = f"/:{fasl_cache}/"
        if not is_sbcl:
            env["RUCL_ASDF_CACHE_DIR"] = fasl_cache
    if is_sbcl:
        cmd = [
            bin_path,
            "--noinform",
            "--no-userinit",
            "--no-sysinit",
            "--non-interactive",
            "--eval",
            "(require :asdf)",
            "--eval",
            expr,
        ]
    else:
        cmd = [bin_path, "-e", expr]
    t0 = time.perf_counter()
    proc = subprocess.run(cmd, capture_output=True, text=True, env=env)
    dt_ms = (time.perf_counter() - t0) * 1000.0
    if proc.returncode != 0:
        raise RuntimeError(
            f"{bin_path} failed (rc={proc.returncode}):\nSTDOUT:\n{proc.stdout}\nSTDERR:\n{proc.stderr}"
        )
    return dt_ms, proc.stdout


def bench_asdf_cold_loads(runs=3):
    libs = ["split-sequence", "alexandria", "trivial-gray-streams", "flexi-streams", "cl-ppcre"]
    dirs_str = central_dirs_lisp()
    results = []
    for lib in libs:
        expr = (
            f"(progn {REGISTRY_SETUP.format(dirs=dirs_str)} "
            f'(asdf:load-system "{lib}") (format t "LOADED~%"))'
        )
        rucl_times = []
        sbcl_times = []
        for _ in range(runs):
            with tempfile.TemporaryDirectory(prefix="rucl_asdf_r_") as tr:
                dt, _ = run_lisp(RUCL_BIN, False, expr, fasl_cache=tr)
                rucl_times.append(dt)
            if SBCL_BIN:
                with tempfile.TemporaryDirectory(prefix="rucl_asdf_s_") as ts:
                    dt, _ = run_lisp(SBCL_BIN, True, expr, fasl_cache=ts)
                    sbcl_times.append(dt)
        r_med = statistics.median(rucl_times)
        s_med = statistics.median(sbcl_times) if sbcl_times else None
        results.append((f"ASDF cold load `{lib}`", r_med, s_med, "OK"))
    return results


WORKLOAD_LISP = r"""
#-asdf (require :asdf)
{registry}
(asdf:load-system "split-sequence")
(asdf:load-system "alexandria")
(asdf:load-system "flexi-streams")
(asdf:load-system "cl-ppcre")
(progn

  (defun bench-ms (thunk)
    (let ((t0 (get-internal-real-time)))
      (let ((chk (funcall thunk)))
        (let ((t1 (get-internal-real-time)))
          (values (/ (* 1000.0d0 (- t1 t0)) internal-time-units-per-second)
                  chk)))))

  ;; 1. cl-ppcre real log parsing + regex replace pipeline (10,000 lines)
  (defun run-ppcre-logs ()
    (let ((rx-line (cl-ppcre:create-scanner
                     "^(\\d+\\.\\d+\\.\\d+\\.\\d+) - (\\w+) \\[([^\\]]+)\\] \"(GET|POST) (/[^ ]*) HTTP/1\\.1\" (\\d+) (\\d+)$"))
          (rx-kv (cl-ppcre:create-scanner "(\\w+)=([0-9]+)"))
          (lines (make-array 4 :initial-contents
                   (list
                     "192.168.1.42 - alice [18/Dec/2026:12:00:01 +0000] \"GET /api/v1/items?id=42&n=7 HTTP/1.1\" 200 1024"
                     "10.0.0.15 - bob [18/Dec/2026:12:00:02 +0000] \"POST /api/v1/orders?qty=3&id=99 HTTP/1.1\" 201 512"
                     "172.16.4.9 - carol [18/Dec/2026:12:00:03 +0000] \"GET /static/app.js HTTP/1.1\" 304 0"
                     "198.51.100.7 - dave [18/Dec/2026:12:00:04 +0000] \"GET /health?ok=1 HTTP/1.1\" 200 16")))
          (total-bytes 0)
          (ok-200 0)
          (kv-sum 0))
      (dotimes (i 10000)
        (let ((line (aref lines (mod i 4))))
          (cl-ppcre:register-groups-bind (ip user ts method path status bytes)
              (rx-line line)
            (declare (ignore ip user ts method))
            (when (string= status "200")
              (incf ok-200))
            (incf total-bytes (parse-integer bytes))
            (cl-ppcre:do-register-groups (k v) (rx-kv path)
              (declare (ignore k))
              (incf kv-sum (parse-integer v))))))
      (+ total-bytes (* ok-200 17) kv-sum)))

  ;; 2. flexi-streams UTF-8 / Latin-1 transcoding (5,000 payloads)
  (defun run-flexi-transcode ()
    (let ((samples (vector
                     "hello, common lisp world! status=200"
                     "café naïve résumé — UTF-8 pipeline"
                     "user=alice;role=admin;region=eu-central-1"
                     "metrics: latency=0.96ms speedup=3.03x"))
          (acc 0))
      (dotimes (i 5000)
        (let* ((s (aref samples (mod i 4)))
               (octets (flex:string-to-octets s :external-format :utf-8))
               (back (flex:octets-to-string octets :external-format :utf-8)))
          (incf acc (+ (length octets) (char-code (char back 0))))))
      acc))

  ;; 3. alexandria + split-sequence CSV/KV data wrangling (5,000 records)
  (defun run-alexandria-wrangle ()
    (let ((rows (vector
                  "id=10,region=us,score=42,tags=a|b|c"
                  "id=20,region=eu,score=88,tags=x|y"
                  "id=30,region=ap,score=15,tags=z"))
          (acc 0))
      (dotimes (i 5000)
        (let* ((row (aref rows (mod i 3)))
               (fields (split-sequence:split-sequence #\, row))
               (alist (mapcar (lambda (f)
                                (let ((kv (split-sequence:split-sequence #\= f)))
                                  (cons (first kv) (second kv))))
                              fields))
               (ht (alexandria:alist-hash-table alist :test #'equal))
               (vals (alexandria:hash-table-values ht))
               (flat (alexandria:flatten (list vals (alexandria:ensure-list i)))))
          (incf acc (+ (length flat) (parse-integer (gethash "score" ht))))))
      acc))

  ;; 4. Self-contained JSON-like parser & serializer (2,000 nested payloads)
  (defun json-skip-ws (s pos len)
    (loop while (and (< pos len)
                     (let ((c (char s pos)))
                       (or (char= c #\Space) (char= c #\Newline)
                           (char= c #\Tab) (char= c #\Return))))
          do (incf pos))
    pos)

  (defun json-parse-val (s pos len)
    (setf pos (json-skip-ws s pos len))
    (let ((c (char s pos)))
      (cond
        ((char= c #\")
         (let ((start (1+ pos))
               (p (1+ pos)))
           (loop while (and (< p len) (char/= (char s p) #\")) do (incf p))
           (values (subseq s start p) (1+ p))))
        ((char= c #\[)
         (incf pos)
         (let ((items nil))
           (setf pos (json-skip-ws s pos len))
           (when (char= (char s pos) #\])
             (return-from json-parse-val (values nil (1+ pos))))
           (loop
             (multiple-value-bind (v next-pos) (json-parse-val s pos len)
               (push v items)
               (setf pos (json-skip-ws s next-pos len))
               (cond ((char= (char s pos) #\,) (incf pos))
                     ((char= (char s pos) #\]) (return (values (nreverse items) (1+ pos))))
                     (t (error "bad array")))))))
        ((char= c #\{)
         (incf pos)
         (let ((ht (make-hash-table :test #'equal)))
           (setf pos (json-skip-ws s pos len))
           (when (char= (char s pos) #\})
             (return-from json-parse-val (values ht (1+ pos))))
           (loop
             (multiple-value-bind (k p1) (json-parse-val s pos len)
               (setf pos (json-skip-ws s p1 len))
               (incf pos) ; skip ':'
               (multiple-value-bind (v p2) (json-parse-val s pos len)
                 (setf (gethash k ht) v)
                 (setf pos (json-skip-ws s p2 len))
                 (cond ((char= (char s pos) #\,) (incf pos))
                       ((char= (char s pos) #\}) (return (values ht (1+ pos))))
                       (t (error "bad object"))))))))
        ((or (char= c #\-) (digit-char-p c))
         (let ((start pos))
           (when (char= c #\-) (incf pos))
           (loop while (and (< pos len) (digit-char-p (char s pos))) do (incf pos))
           (values (parse-integer s :start start :end pos) pos)))
        (t (error "unexpected char")))))

  (defun run-json-parse ()
    (let ((payload "{\"service\":\"rucl-api\",\"version\":1,\"nodes\":[{\"id\":10,\"ok\":1,\"tags\":[\"lisp\",\"rust\",\"jit\"]},{\"id\":20,\"ok\":2,\"tags\":[\"mcp\",\"sly\"]}],\"count\":42}")
          (acc 0))
      (dotimes (i 2000)
        (multiple-value-bind (obj _end) (json-parse-val payload 0 (length payload))
          (declare (ignore _end))
          (let ((nodes (gethash "nodes" obj)))
            (incf acc (+ (gethash "count" obj)
                         (gethash "id" (first nodes))
                         (length (gethash "tags" (second nodes))))))))
      acc))

  (dolist (spec (list (cons "PPCRE-LOGS-10K" #'run-ppcre-logs)
                      (cons "FLEXI-UTF8-5K" #'run-flexi-transcode)
                      (cons "ALEXANDRIA-CSV-5K" #'run-alexandria-wrangle)
                      (cons "JSON-PARSE-2K" #'run-json-parse)))
    ;; Warmup once, then measure steady-state
    (funcall (cdr spec))
    (multiple-value-bind (ms chk) (bench-ms (cdr spec))
      (format t "BENCH ~A ~,3F ~A~%" (car spec) ms chk))))
"""


def run_steady_workloads(runs=3):
    dirs_str = central_dirs_lisp()
    script_src = WORKLOAD_LISP.replace("{registry}", REGISTRY_SETUP.format(dirs=dirs_str))
    rucl_samples = {}
    rucl_chk = {}
    sbcl_samples = {}
    sbcl_chk = {}

    with tempfile.NamedTemporaryFile("w", suffix=".lisp", delete=False) as tf:
        tf.write(script_src)
        script_path = tf.name

    try:
        for _ in range(runs):
            proc = subprocess.run([RUCL_BIN, script_path], capture_output=True, text=True)
            if proc.returncode != 0:
                raise RuntimeError(f"RUCL failed:\nSTDOUT:\n{proc.stdout}\nSTDERR:\n{proc.stderr}")
            for line in proc.stdout.splitlines():
                parts = line.split()
                if len(parts) == 4 and parts[0] == "BENCH":
                    rucl_samples.setdefault(parts[1], []).append(float(parts[2]))
                    rucl_chk[parts[1]] = parts[3]
            if SBCL_BIN:
                proc = subprocess.run([SBCL_BIN, "--script", script_path], capture_output=True, text=True)
                if proc.returncode != 0:
                    raise RuntimeError(f"SBCL failed:\nSTDOUT:\n{proc.stdout}\nSTDERR:\n{proc.stderr}")
                for line in proc.stdout.splitlines():
                    parts = line.split()
                    if len(parts) == 4 and parts[0] == "BENCH":
                        sbcl_samples.setdefault(parts[1], []).append(float(parts[2]))
                        sbcl_chk[parts[1]] = parts[3]
    finally:
        os.unlink(script_path)

    results = []
    for name in rucl_samples:
        r_med = statistics.median(rucl_samples[name])
        s_med = statistics.median(sbcl_samples[name]) if name in sbcl_samples else None
        chk = rucl_chk[name]
        if name in sbcl_chk and sbcl_chk[name] != chk:
            chk = f"MISMATCH({chk} vs {sbcl_chk[name]})"
        results.append((name, r_med, s_med, chk))
    return results


def main():
    print(f"RUCL : {RUCL_BIN}")
    if SBCL_BIN:
        sbcl_ver = subprocess.check_output([SBCL_BIN, "--version"], text=True).strip()
        print(f"SBCL : {sbcl_ver}")
    print("Runs : median of 3 runs\n")

    print("### 1. Cold ASDF Compile + Load (Fresh FASL Cache Per Run)")
    print("| Library | RUCL (ms) | SBCL (ms) | RUCL vs SBCL |")
    print("| :--- | ---: | ---: | ---: |")
    for name, r_ms, s_ms, _ in bench_asdf_cold_loads():
        if s_ms is not None:
            ratio = s_ms / max(r_ms, 0.001)
            tag = f"{ratio:.2f}x faster" if ratio >= 1.0 else f"{1.0/ratio:.2f}x slower"
            print(f"| {name} | {r_ms:.1f} ms | {s_ms:.1f} ms | {tag} |")
        else:
            print(f"| {name} | {r_ms:.1f} ms | N/A | N/A |")

    print("\n### 2. Real-World Library Workloads (In-Process Steady-State, Verified Checksums)")
    print("| Workload | RUCL (ms) | SBCL (ms) | RUCL vs SBCL | Checksum |")
    print("| :--- | ---: | ---: | ---: | :--- |")
    ratios = []
    for name, r_ms, s_ms, chk in run_steady_workloads():
        if s_ms is not None:
            ratio = s_ms / max(r_ms, 0.001)
            ratios.append(ratio)
            tag = f"{ratio:.2f}x faster" if ratio >= 1.0 else f"{1.0/ratio:.2f}x slower"
            print(f"| {name} | {r_ms:.2f} ms | {s_ms:.2f} ms | {tag} | {chk} |")
        else:
            print(f"| {name} | {r_ms:.2f} ms | N/A | N/A | {chk} |")
    if ratios:
        geo = 1.0
        for r in ratios:
            geo *= r
        geo **= 1.0 / len(ratios)
        print(f"\nGeometric mean (real-world library workloads): {geo:.2f}x vs SBCL")


if __name__ == "__main__":
    main()
