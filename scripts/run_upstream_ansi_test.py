#!/usr/bin/env python3
"""Run Paul Dietz's upstream ansi-test suite against RUCL chapter-by-chapter.

Requires upstream ansi-test cloned at ANSI_TEST_DIR (default: /tmp/rucl-eval/ansi-test).
Runs every test file cleanly inside per-chapter isolated subprocesses (falling back
to per-file isolation if a chapter crashes or times out), and prints a complete
chapter table plus the top error/failure clusters.
"""

from __future__ import annotations

import argparse
from collections import Counter
import os
import re
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT_DIR = Path(__file__).resolve().parent.parent
DEFAULT_ANSI_DIR = Path(os.environ.get("ANSI_TEST_DIR", "/tmp/rucl-eval/ansi-test"))
DEFAULT_RUCL_BIN = Path(os.environ.get("RUCL_BIN", ROOT_DIR / "target/release/rucl"))

# Canonical chapter order matching gclload2.lsp
CHAPTERS = [
    "symbols",
    "eval-and-compile",
    "data-and-control-flow",
    "iteration",
    "objects",
    "conditions",
    "cons",
    "arrays",
    "hash-tables",
    "packages",
    "numbers",
    "sequences",
    "structures",
    "types-and-classes",
    "strings",
    "characters",
    "pathnames",
    "files",
    "streams",
    "printer",
    "reader",
    "system-construction",
    "environment",
    "misc",
]


def parse_load_lsp(chapter_dir: Path) -> tuple[list[str], list[str]]:
    """Extract (aux_files, test_files) from <chapter>/load.lsp."""
    load_lsp = chapter_dir / "load.lsp"
    if not load_lsp.exists():
        return [], sorted(
            p.name for p in chapter_dir.glob("*.lsp") if p.name != "load.lsp"
        )
    text = load_lsp.read_text(encoding="utf-8", errors="replace")
    # Strip Lisp line comments `;...` before scanning calls
    stripped = re.sub(r";[^\n]*", "", text)
    aux_files = re.findall(r'\(compile-and-load\*\s+"([^"]+)"', stripped)
    test_files = re.findall(r'\(load\s+"([^"]+)"', stripped)
    return aux_files, test_files


def make_driver_lisp(chapter: str, aux_files: list[str], test_files: list[str]) -> str:
    aux_forms = "\n".join(
        f'  (handler-case (compile-and-load* "{a}") '
        f'(error (c) (format t "RUCL_ANSI_AUX_ERR|{a}|~A~%" '
        f'(substitute #\\Space #\\Newline (princ-to-string c)))))'
        for a in aux_files
    )
    file_forms = []
    for tf in test_files:
        rel = f"{chapter}/{tf}"
        file_forms.append(
            f'  (rt:rem-all-tests)\n'
            f'  (handler-case\n'
            f'    (progn\n'
            f'      (let ((*default-pathname-defaults* (truename #P"{chapter}/")))\n'
            f'        (load "{tf}"))\n'
            f'      (handler-case\n'
            f'        (progn\n'
            f'          (let ((s (make-string-output-stream)))\n'
            f'            (rt:do-tests :out s))\n'
            f'          (let ((p (length rt:*passed-tests*))\n'
            f'                (f (length rt:*failed-tests*)))\n'
            f'            (format t "RUCL_ANSI_FILE|{rel}|OK|~A|~A|~A~%" p f '
            f'(substitute #\\Space #\\Newline (prin1-to-string rt:*failed-tests*)))))\n'
            f'        (error (c)\n'
            f'          (format t "RUCL_ANSI_FILE|{rel}|RUN_ERR|~A~%" '
            f'(substitute #\\Space #\\Newline (princ-to-string c))))))\n'
            f'    (error (c)\n'
            f'      (format t "RUCL_ANSI_FILE|{rel}|LOAD_ERR|~A~%" '
            f'(substitute #\\Space #\\Newline (princ-to-string c)))))'
        )
    body = "\n".join(file_forms)
    return f"""(handler-case
  (load "gclload1.lsp")
  (error (c)
    (format t "RUCL_ANSI_HARNESS_ERR|~A~%" (substitute #\\Space #\\Newline (princ-to-string c)))))
(in-package :cl-test)
(progn
{aux_forms}
{body}
)
"""


def run_batch(
    rucl_bin: Path,
    ansi_dir: Path,
    chapter: str,
    aux_files: list[str],
    test_files: list[str],
    timeout_s: float,
) -> tuple[bool, list[dict], str]:
    script_src = make_driver_lisp(chapter, aux_files, test_files)
    with tempfile.NamedTemporaryFile(
        mode="w", suffix=".lisp", prefix=f"rucl_ansi_{chapter}_", delete=False
    ) as tf:
        tf.write(script_src)
        driver_path = Path(tf.name)

    try:
        proc = subprocess.run(
            [str(rucl_bin), str(driver_path)],
            cwd=str(ansi_dir),
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            errors="replace",
            timeout=timeout_s,
        )
    except subprocess.TimeoutExpired as exc:
        out = (exc.stdout or "") if isinstance(exc.stdout, str) else ""
        return False, parse_output_records(out), f"TIMEOUT after {timeout_s:.0f}s"
    finally:
        driver_path.unlink(missing_ok=True)

    records = parse_output_records(proc.stdout)
    crashed = proc.returncode != 0 and len(records) < len(test_files)
    err_detail = (proc.stderr or proc.stdout).strip().splitlines()[-1:] or [""]
    return not crashed, records, err_detail[0] if crashed else ""


def parse_output_records(stdout: str) -> list[dict]:
    records = []
    for line in stdout.splitlines():
        if not line.startswith("RUCL_ANSI_FILE|"):
            continue
        parts = line.split("|", 5)
        if len(parts) < 4:
            continue
        file_rel, status = parts[1], parts[2]
        if status == "OK" and len(parts) >= 5:
            passed = int(parts[3]) if parts[3].isdigit() else 0
            failed = int(parts[4]) if parts[4].isdigit() else 0
            failed_names = parts[5] if len(parts) > 5 else "NIL"
            records.append(
                {
                    "file": file_rel,
                    "status": "OK",
                    "passed": passed,
                    "failed": failed,
                    "failed_names": failed_names,
                    "error": "",
                }
            )
        else:
            err = "|".join(parts[3:])
            records.append(
                {
                    "file": file_rel,
                    "status": status,
                    "passed": 0,
                    "failed": 0,
                    "failed_names": "NIL",
                    "error": err,
                }
            )
    return records


def run_chapter(
    rucl_bin: Path,
    ansi_dir: Path,
    chapter: str,
    timeout_s: float,
    per_file_timeout_s: float,
) -> tuple[list[dict], Counter]:
    chapter_dir = ansi_dir / chapter
    aux_files, test_files = parse_load_lsp(chapter_dir)
    if not test_files:
        return [], Counter()

    ok, records, err_msg = run_batch(
        rucl_bin, ansi_dir, chapter, aux_files, test_files, timeout_s
    )
    if ok and len(records) == len(test_files):
        return records, Counter()

    # Fallback: isolate per file cleanly so one crash/timeout never drops siblings.
    done_map = {r["file"]: r for r in records}
    out_records = []
    timeouts = Counter()
    for tf in test_files:
        rel = f"{chapter}/{tf}"
        if rel in done_map:
            out_records.append(done_map[rel])
            continue
        f_ok, f_recs, f_err = run_batch(
            rucl_bin, ansi_dir, chapter, aux_files, [tf], per_file_timeout_s
        )
        if f_recs:
            out_records.append(f_recs[0])
        else:
            st = "TIMEOUT" if "TIMEOUT" in f_err else "CRASH"
            if st == "TIMEOUT":
                timeouts[rel] += 1
            out_records.append(
                {
                    "file": rel,
                    "status": st,
                    "passed": 0,
                    "failed": 0,
                    "failed_names": "NIL",
                    "error": f_err or err_msg,
                }
            )
    return out_records, timeouts


def normalize_error(msg: str) -> str:
    msg = re.sub(r"0x[0-9a-fA-F]+", "0xADDR", msg)
    msg = re.sub(r"id=\d+", "id=N", msg)
    msg = msg.strip()
    return msg[:110]


def main() -> int:
    parser = argparse.ArgumentParser(description="Run upstream Paul Dietz ansi-test on RUCL")
    parser.add_argument("--chapter", action="append", help="Specific chapter(s) to run")
    parser.add_argument("--all", action="store_true", help="Run all 24 chapters")
    parser.add_argument("--rucl-bin", type=Path, default=DEFAULT_RUCL_BIN)
    parser.add_argument("--ansi-dir", type=Path, default=DEFAULT_ANSI_DIR)
    parser.add_argument("--chapter-timeout", type=float, default=25.0)
    parser.add_argument("--file-timeout", type=float, default=6.0)
    args = parser.parse_args()

    if not args.ansi_dir.is_dir():
        print(f"error: ansi-test directory not found: {args.ansi_dir}", file=sys.stderr)
        return 2
    if not args.rucl_bin.is_file():
        print(f"error: rucl binary not found: {args.rucl_bin}", file=sys.stderr)
        return 2

    sandbox_scratch = args.ansi_dir / "sandbox" / "scratch"
    if sandbox_scratch.exists():
        import shutil
        shutil.rmtree(sandbox_scratch, ignore_errors=True)
    (args.ansi_dir / "sandbox").mkdir(exist_ok=True)

    chapters = args.chapter if args.chapter else CHAPTERS
    t_start = time.perf_counter()

    error_counts: Counter[str] = Counter()
    totals = {
        "files_total": 0,
        "files_ok": 0,
        "files_err": 0,
        "passed": 0,
        "failed": 0,
        "timeouts": 0,
    }

    print(f"RUCL binary : {args.rucl_bin}")
    print(f"ansi-test   : {args.ansi_dir}")
    print()
    print("| Chapter | Files OK/Tot | Passed | Failed | FileErr/TO | Pass % | Time |")
    print("| :--- | ---: | ---: | ---: | ---: | ---: | ---: |")

    for ch in chapters:
        t0 = time.perf_counter()
        recs, timeouts = run_chapter(
            args.rucl_bin,
            args.ansi_dir,
            ch,
            args.chapter_timeout,
            args.file_timeout,
        )
        dt = time.perf_counter() - t0
        f_tot = len(recs)
        f_ok = sum(1 for r in recs if r["status"] == "OK")
        f_err = f_tot - f_ok
        passed = sum(r["passed"] for r in recs)
        failed = sum(r["failed"] for r in recs)
        to_cnt = sum(timeouts.values())
        ran = passed + failed
        pct = (100.0 * passed / ran) if ran > 0 else 0.0

        for r in recs:
            if r["status"] != "OK" and r["error"]:
                error_counts[f"[{r['status']}] {normalize_error(r['error'])}"] += 1

        totals["files_total"] += f_tot
        totals["files_ok"] += f_ok
        totals["files_err"] += f_err
        totals["passed"] += passed
        totals["failed"] += failed
        totals["timeouts"] += to_cnt

        print(
            f"| {ch:<21} | {f_ok:3d}/{f_tot:<3d} | {passed:6d} | {failed:6d} | "
            f"{f_err:3d}/{to_cnt:<2d} | {pct:5.1f}% | {dt:4.1f}s |"
        )
        sys.stdout.flush()

    total_ran = totals["passed"] + totals["failed"]
    total_pct = (100.0 * totals["passed"] / total_ran) if total_ran > 0 else 0.0
    total_dt = time.perf_counter() - t_start
    print("| :--- | ---: | ---: | ---: | ---: | ---: | ---: |")
    print(
        f"| **TOTAL**             | {totals['files_ok']:3d}/{totals['files_total']:<3d} | "
        f"{totals['passed']:6d} | {totals['failed']:6d} | "
        f"{totals['files_err']:3d}/{totals['timeouts']:<2d} | {total_pct:5.1f}% | {total_dt:4.1f}s |"
    )

    if error_counts:
        print("\n### Top 20 File-Level Error Clusters\n")
        for msg, cnt in error_counts.most_common(20):
            print(f"- ({cnt}x) {msg}")

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
