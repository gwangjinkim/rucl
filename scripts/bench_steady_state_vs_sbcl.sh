#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
RUCL_BIN="$ROOT_DIR/target/release/rucl"
BENCH_FILE="$ROOT_DIR/benches/steady_state_bench.lisp"

if [[ ! -x "$RUCL_BIN" ]]; then
  echo "Building rucl release binary..."
  cargo build --release --manifest-path "$ROOT_DIR/Cargo.toml" --quiet
fi

if ! command -v sbcl >/dev/null 2>&1; then
  echo "ERROR: sbcl not found on PATH" >&2
  exit 1
fi

echo "=== RUCL vs SBCL Pure Steady-State Benchmarks (excluding startup & compile) ==="
echo "RUCL : $("$RUCL_BIN" --version 2>&1 || true)"
echo "SBCL : $(sbcl --version)"
echo "Runs : median of 3 runs per benchmark"
echo ""

python3 - "$RUCL_BIN" "$BENCH_FILE" <<'PYEOF'
import subprocess, sys, statistics

rucl_bin, bench_file = sys.argv[1], sys.argv[2]

def run_suite(cmd):
    runs = {}
    checks = {}
    for _ in range(3):
        proc = subprocess.run(cmd, capture_output=True, text=True, check=True)
        for line in proc.stdout.splitlines():
            parts = line.split()
            if len(parts) == 4 and parts[0] == "BENCH":
                name, ms, chk = parts[1], float(parts[2]), parts[3]
                runs.setdefault(name, []).append(ms)
                checks[name] = chk
    return {k: (statistics.median(v), checks[k]) for k, v in runs.items()}

rucl_res = run_suite([rucl_bin, bench_file])
sbcl_res = run_suite(["sbcl", "--script", bench_file])

print("| Benchmark | RUCL (ms) | SBCL (ms) | RUCL vs SBCL | Checksum |")
print("| :--- | ---: | ---: | ---: | :--- |")
ratios = []
for name in rucl_res:
    r_ms, r_chk = rucl_res[name]
    s_ms, s_chk = sbcl_res[name]
    ratio = s_ms / max(r_ms, 0.001)
    ratios.append(ratio)
    chk_note = r_chk if r_chk == s_chk else f"MISMATCH ({r_chk} vs {s_chk})"
    tag = f"{ratio:.2f}x" if ratio >= 1.0 else f"{ratio:.2f}x ({1.0/ratio:.1f}x slower)"
    print(f"| {name} | {r_ms:.2f} ms | {s_ms:.2f} ms | {tag} | {chk_note} |")

geo = 1.0
for x in ratios:
    geo *= x
geo **= (1.0 / len(ratios))
print(f"\nGeometric mean steady-state speed vs SBCL: {geo:.2f}x")
PYEOF
