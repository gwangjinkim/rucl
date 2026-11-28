#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT_DIR"

RUCL_BIN="${RUCL_BIN:-$ROOT_DIR/target/release/rucl}"
if [ ! -x "$RUCL_BIN" ]; then
  echo "Building release rucl binary..." >&2
  cargo build --release --quiet -p rucl-cli
fi

python3 - "$ROOT_DIR" "$RUCL_BIN" <<'PYEOF'
import os
import shutil
import statistics
import subprocess
import sys
import tempfile
import time

root_dir = sys.argv[1]
rucl_bin = sys.argv[2]
sbcl_bin = shutil.which("sbcl")

def time_cmd_median(cmd, runs=3):
    samples = []
    for _ in range(runs):
        t0 = time.perf_counter()
        proc = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, check=True)
        dt_ms = (time.perf_counter() - t0) * 1000.0
        samples.append(dt_ms)
        _ = proc.stdout
    return statistics.median(samples)

benches = [
    ("Gabriel + Fib + Rationals", os.path.join(root_dir, "benches/gabriel_bench.lisp")),
    ("Wouldwork AI Planner", os.path.join(root_dir, "benches/wouldwork_bench.lisp")),
    ("Ecosystem Suite", os.path.join(root_dir, "benches/ecosystem_packages_bench.lisp")),
    ("Real-World App Suite", os.path.join(root_dir, "benches/realworld_app_bench.lisp")),
]

sbcl_ver = "N/A"
if sbcl_bin:
    sbcl_ver = subprocess.check_output([sbcl_bin, "--version"], text=True).strip()

print(f"RUCL binary: {rucl_bin}")
print(f"SBCL binary: {sbcl_ver}")
print()
print("| Benchmark | RUCL (ms) | SBCL (ms) | Speedup |")
print("| :--- | ---: | ---: | ---: |")

for label, path in benches:
    rucl_ms = time_cmd_median([rucl_bin, path])
    if sbcl_bin:
        sbcl_ms = time_cmd_median([
            sbcl_bin, "--noinform", "--no-userinit", "--no-sysinit",
            "--non-interactive", "--load", path,
        ])
        ratio = sbcl_ms / rucl_ms if rucl_ms > 0 else 0.0
        print(f"| {label} | {rucl_ms:.2f} | {sbcl_ms:.2f} | {ratio:.2f}x |")
    else:
        print(f"| {label} | {rucl_ms:.2f} | N/A | N/A |")

rucl_cold_ms = time_cmd_median([rucl_bin, "-e", "(+ 1 2)"])
if sbcl_bin:
    sbcl_cold_ms = time_cmd_median([
        sbcl_bin, "--noinform", "--no-userinit", "--no-sysinit",
        "--non-interactive", "--eval", "(print (+ 1 2))",
    ])
    cold_ratio = sbcl_cold_ms / rucl_cold_ms if rucl_cold_ms > 0 else 0.0
    print(f"| Cold Start (`(+ 1 2)`) | {rucl_cold_ms:.2f} | {sbcl_cold_ms:.2f} | {cold_ratio:.2f}x |")
else:
    print(f"| Cold Start (`(+ 1 2)`) | {rucl_cold_ms:.2f} | N/A | N/A |")

with tempfile.TemporaryDirectory(prefix="rucl_standalone_bench_") as tmp:
    exe_path = os.path.join(tmp, "standalone-42")
    build_expr = (
        f'(progn '
        f'(defun main () (format t "42~%")) '
        f'(sb-ext:save-lisp-and-die "{exe_path}" :toplevel #\'main :executable t))'
    )
    subprocess.run([rucl_bin, "-e", build_expr], check=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    size_bytes = os.path.getsize(exe_path)
    size_str = f"{size_bytes / 1024.0:.1f} KB" if size_bytes < 1024 * 1024 else f"{size_bytes / (1024.0 * 1024.0):.2f} MB"
    exe_ms = time_cmd_median([exe_path])
    print(f"| Standalone Executable (`{size_str}`) | {exe_ms:.2f} | N/A | — |")
PYEOF
