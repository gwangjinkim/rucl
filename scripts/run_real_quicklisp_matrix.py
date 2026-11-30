#!/usr/bin/env python3
"""Run unmodified upstream Quicklisp libraries via ASDF on RUCL and summarize results."""

import glob
import os
import subprocess
import sys
import tempfile
import time

REPO_ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
RUCL_BIN = os.path.join(REPO_ROOT, "target", "release", "rucl")
QL_SRC = "/tmp/rucl-eval/quicklisp-src"

LIBS = [
    (
        "trivial-features",
        None,
        "(let ((ok (or (member :darwin *features*) (member :linux *features*) (member :unix *features*)))) "
        "(if ok (format t \"SMOKE_OK features~%\") (error \"missing os feature\")))",
    ),
    (
        "alexandria",
        None,
        "(let ((f (alexandria:flatten (quote ((1 (2)) 3)))) (i (alexandria:iota 4))) "
        "(if (and (equal f (quote (1 2 3))) (equal i (quote (0 1 2 3)))) "
        "(format t \"SMOKE_OK ~S ~S~%\" f i) (error \"bad alexandria result\")))",
    ),
    (
        "split-sequence",
        "split-sequence/tests",
        "(let ((res (split-sequence:split-sequence #\\: \"a:b::c\"))) "
        "(if (equal res (quote (\"a\" \"b\" \"\" \"c\"))) "
        "(format t \"SMOKE_OK ~S~%\" res) (error \"bad split-sequence ~S\" res)))",
    ),
    (
        "trivial-gray-streams",
        "trivial-gray-streams-test",
        "(let ((c (find-class (quote trivial-gray-streams:fundamental-character-output-stream)))) "
        "(format t \"SMOKE_OK ~S~%\" (class-name c)))",
    ),
    (
        "babel",
        None,
        "(let* ((b (babel:string-to-octets \"hi\" :encoding :utf-8)) "
        "(s (babel:octets-to-string b :encoding :utf-8))) "
        "(if (string= s \"hi\") (format t \"SMOKE_OK ~S~%\" s) (error \"bad babel ~S\" s)))",
    ),
    (
        "flexi-streams",
        "flexi-streams-test",
        "(let ((vec (flexi-streams:with-output-to-sequence (s) (write-byte 65 s) (write-byte 66 s)))) "
        "(if (equalp vec #(65 66)) (format t \"SMOKE_OK ~S~%\" vec) (error \"bad flexi ~S\" vec)))",
    ),
    (
        "cl-ppcre",
        "cl-ppcre/test",
        "(multiple-value-bind (m regs) (cl-ppcre:scan-to-strings \"([0-9]+)-([a-z]+)\" \"id=42-ok\") "
        "(if (and (string= m \"42-ok\") (equalp regs #(\"42\" \"ok\"))) "
        "(format t \"SMOKE_OK ~S ~S~%\" m regs) (error \"bad ppcre ~S ~S\" m regs)))",
    ),
    (
        "bordeaux-threads",
        None,
        "(let ((lk (bt:make-lock \"m\"))) "
        "(bt:with-lock-held (lk) (format t \"SMOKE_OK lock~%\")))",
    ),
    (
        "closer-mop",
        None,
        "(progn (defclass rucl-t2-c () ((x :initarg :x :accessor rucl-t2-x))) "
        "(closer-mop:ensure-finalized (find-class (quote rucl-t2-c))) "
        "(let ((slots (closer-mop:class-slots (find-class (quote rucl-t2-c))))) "
        "(format t \"SMOKE_OK slots=~D~%\" (length slots))))",
    ),
    (
        "fiveam",
        None,
        "(progn (fiveam:def-suite rucl-t2-suite) (fiveam:in-suite rucl-t2-suite) "
        "(fiveam:test add-ok (fiveam:is (= 4 (+ 2 2)))) "
        "(if (fiveam:run! (quote rucl-t2-suite)) "
        "(format t \"SMOKE_OK fiveam~%\") (error \"fiveam suite failed\")))",
    ),
]


def find_registry_dirs():
    dirs = set()
    for asd in glob.glob(os.path.join(QL_SRC, "**", "*.asd"), recursive=True):
        dirs.add(os.path.dirname(asd) + "/")
    return sorted(dirs)


def run_one(lib, test_sys, smoke_lisp):
    reg_dirs = find_registry_dirs()
    reg_entries = "\n".join(f'  (pushnew #P"{d}" asdf:*central-registry* :test #\'equal)' for d in reg_dirs)
    test_block = ""
    if test_sys:
        test_block = f"""
(handler-case
    (progn
      (asdf:load-system "{test_sys}")
      (asdf:test-system "{lib}")
      (format t "TEST_OK~%"))
  (error (e)
    (format t "TEST_ERR ~A: ~A~%" (type-of e) e)))
"""
    script = f"""
(progn
{reg_entries}
)
(defvar *rucl-t2-loaded* nil)
(handler-case
    (progn
      (asdf:load-system "{lib}")
      (setf *rucl-t2-loaded* t)
      (format t "LOAD_OK~%"))
  (error (e)
    (format t "LOAD_ERR ~A: ~A~%" (type-of e) e)))
(when *rucl-t2-loaded*
  (eval (read-from-string {lisp_str(f"""(handler-case {smoke_lisp}
    (error (e) (format t "SMOKE_ERR ~A: ~A~%" (type-of e) e)))""")})))
"""
    if test_sys:
        script += f"""
(when *rucl-t2-loaded*
  (eval (read-from-string {lisp_str(test_block)})))
"""
    with tempfile.NamedTemporaryFile("w", suffix=".lisp", delete=False) as tf:
        tf.write(script)
        path = tf.name
    t0 = time.monotonic()
    try:
        proc = subprocess.run(
            [RUCL_BIN, path],
            capture_output=True,
            text=True,
            timeout=25,
        )
        dt = time.monotonic() - t0
        out = proc.stdout + "\n" + proc.stderr
        rc = proc.returncode
    except subprocess.TimeoutExpired as exc:
        dt = time.monotonic() - t0
        out = (exc.stdout or b"").decode(errors="replace") if isinstance(exc.stdout, bytes) else (exc.stdout or "")
        rc = -1
        return "TIMEOUT", "-", "-", f"Timed out after {dt:.1f}s", dt
    finally:
        os.unlink(path)

    load_stat = "LOAD_FAIL"
    smoke_stat = "-"
    test_stat = "-"
    detail = ""
    for line in out.splitlines():
        if line.startswith("LOAD_OK"):
            load_stat = "PASS"
        elif line.startswith("LOAD_ERR "):
            load_stat = "FAIL"
            detail = line[len("LOAD_ERR "):].strip()
        elif line.startswith("SMOKE_OK"):
            smoke_stat = "PASS"
        elif line.startswith("SMOKE_ERR "):
            smoke_stat = "FAIL"
            if not detail:
                detail = line[len("SMOKE_ERR "):].strip()
        elif line.startswith("TEST_OK"):
            test_stat = "PASS"
        elif line.startswith("TEST_ERR "):
            test_stat = "FAIL"
            if not detail:
                detail = line[len("TEST_ERR "):].strip()
    if rc != 0 and load_stat == "LOAD_FAIL":
        load_stat = f"CRASH({rc})"
        lines = [l.strip() for l in out.splitlines() if l.strip()]
        detail = lines[-1] if lines else f"rc={rc}"
    elif load_stat == "LOAD_FAIL" and not detail:
        lines = [l.strip() for l in out.splitlines() if l.strip()]
        detail = lines[-1] if lines else f"rc={rc}"
    return load_stat, smoke_stat, test_stat, detail, dt


def lisp_str(s):
    escaped = s.replace("\\", "\\\\").replace('"', '\\"')
    return f'"{escaped}"'


def clean_fasl_caches():
    for root, _, files in os.walk(QL_SRC):
        for fn in files:
            if fn.endswith(".fasl"):
                os.unlink(os.path.join(root, fn))


def main():
    if not os.path.exists(RUCL_BIN):
        print(f"Missing binary: {RUCL_BIN}", file=sys.stderr)
        sys.exit(2)
    clean_fasl_caches()
    print(f"RUCL binary  : {RUCL_BIN}")
    print(f"Quicklisp src: {QL_SRC}\n")
    print("| Library | asdf:load-system | Smoke | Test Suite | Time | Error / Note |")
    print("| :--- | :---: | :---: | :---: | ---: | :--- |")
    loaded = 0
    smoked = 0
    for lib, test_sys, smoke in LIBS:
        load_stat, smoke_stat, test_stat, detail, dt = run_one(lib, test_sys, smoke)
        if load_stat == "PASS":
            loaded += 1
        if smoke_stat == "PASS":
            smoked += 1
        short_detail = detail[:110] + ("..." if len(detail) > 110 else "")
        short_detail = short_detail.replace("|", "\\|")
        print(f"| {lib} | {load_stat} | {smoke_stat} | {test_stat} | {dt:.2f}s | {short_detail} |")
    print(f"\nSummary: {loaded}/{len(LIBS)} loaded via ASDF, {smoked}/{len(LIBS)} smoke checks passed.")


if __name__ == "__main__":
    main()
