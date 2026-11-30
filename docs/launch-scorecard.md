# RUCL v1.0 World Launch Acceptance Scorecard (`docs/launch-scorecard.md`)

**Date:** 2026-11-30  
**Hardware / Reference Oracle:** Apple Silicon ARM64 (`macOS`) vs **SBCL 2.6.9**  
**Workspace Policy:** Safe Rust (`#![forbid(unsafe_code)]` outside isolated `rucl-jit` executable pages), 0 Clippy warnings, zero external crates added beyond the workspace baseline (`Cargo.lock`).

---

## Acceptance Gate Matrix

| Gate | Target / Command | Observed Result | Status |
| :--- | :--- | :--- | :--- |
| **Static Hygiene & Safety** | `make check` (`cargo clippy --workspace --all-targets -- -D warnings`) | Exited `0`, 0 warnings | PASS |
| **ANSI Common Lisp Compliance (Unit Suite)** | `make test-ansi` (`crates/rucl-vm/tests/ansi_compliance.rs`) | `147 passed; 0 failed` (`0.34s`–`0.37s`) | PASS |
| **Upstream Paul Dietz `ansi-test` Corpus** | `python3 scripts/run_upstream_ansi_test.py --all` (`/tmp/rucl-eval/ansi-test`) | **`711/712` files OK (`0` crashes, `0` timeouts), `18,332 passed / 3,575 failed` (`83.7%` across `21,907` forms, `26.5s`)** — up from `533/712`, `10,135` passed | MEASURED |
| **Real Unmodified Quicklisp Matrix** | `python3 scripts/run_real_quicklisp_matrix.py` (`/tmp/rucl-eval/quicklisp-src`) | **`9/10` loaded via `asdf:load-system`**, **`8/10` smoke PASS** (`trivial-features`, `alexandria`, `split-sequence`, `trivial-gray-streams`, `flexi-streams`, `cl-ppcre`, `bordeaux-threads`, `fiveam`), **`3` upstream test suites PASS** (`split-sequence/tests`, `trivial-gray-streams-test`, `flexi-streams-test`); `babel` loads (`smoke` fails), `closer-mop` & `cl-ppcre/test` fail | MEASURED |
| **Quicklisp Top-20 & SBCL Idioms (Internal Gate)** | `cargo test -p rucl-vm --test quicklisp_top20_gate` | `4 passed; 0 failed` (`0.05s`) | PASS |
| **SBCL 2.6.9 Differential Oracle** | `cargo test -p rucl-vm --test sbcl_differential` | `6 passed; 0 failed` across `:INTERPRET`, `:AUTO`, `:COMPILE` | PASS |
| **MCP Autonomous Agent Debug Loop** | `cargo test -p rucl-mcp --test launch_agent_debugger_gate` | `1 passed; 0 failed` | PASS |
| **Human REPL, Debugger & Slynk** | `cargo test -p rucl-repl` (`repl_and_debugger` 6/6, `slynk_protocol` 2/2) + [01_human_debugger_demo.lisp](file:///Users/josephus/projects/antigravity/rucl/examples/01_human_debugger_demo.lisp) | All tests passing | PASS |
| **Dual-Arch Native JIT** | `cargo test -p rucl-jit` (`6` unit + `25` ARM64 + `3` x86-64 codegen) + [ci.yml](file:///Users/josephus/projects/antigravity/rucl/.github/workflows/ci.yml) | ARM64 execution (`25/25`) & cross-platform x86-64 System V codegen (`3/3`) passing | PASS (x86-64 live exec runs in CI on `ubuntu-latest`) |
| **Standalone Executables & `ruclo`** | `cargo test -p ruclo` (`2+2`) + `cargo test -p rucl-cli` (`2+3`) + `make build` | All passing; `SAVE-LISP-AND-DIE :executable t` and `ruclo build` verified directly | PASS |
| **Whole-Process CLI vs SBCL 2.6.9** | `./scripts/bench_vs_sbcl.sh` (median of 3 runs) | **5 / 5 Wins:** **Gabriel:** `8.58 ms` vs `16.94 ms` (**`1.97x`**), **Wouldwork:** `37.83 ms` vs `71.65 ms` (**`1.89x`**), **Ecosystem:** `35.71 ms` vs `66.34 ms` (**`1.86x`**), **Real-World App:** `25.85 ms` vs `78.97 ms` (**`3.05x`**), **Cold Start:** `6.14 ms` vs `13.11 ms` (**`2.14x`**) | PASS |
| **Pure Steady-State vs SBCL 2.6.9** | `./scripts/bench_steady_state_vs_sbcl.sh` (`benches/steady_state_bench.lisp`, excl. startup & compile) | **`0.62x` geomean vs SBCL:** `FIB-35` **`1.51x`**, `TAK-200` **`1.05x`**, `FIXNUM-LOOP-50M` **`0.99x`**, `CONS-TRAV-5M` `0.85x`, `HASH-TABLE-100K` `0.61x`, `VECTOR-SIEVE-100K` `0.60x`, `CLOS-DISPATCH-500K` `0.52x` (up from `0.07x`), `DFLOAT-LOOP-20M` `0.09x` (11.5x slower; boxed `f64`) | MEASURED |
| **Release & Packaging Readiness** | [release.yml](file:///Users/josephus/projects/antigravity/rucl/.github/workflows/release.yml) & [rucl.rb](file:///Users/josephus/projects/antigravity/rucl/packaging/homebrew/rucl.rb) | 4-target GitHub Release tarball workflow + Homebrew formula created | READY |

---

## Known Boundaries & Honest Caveats (vs Production SBCL)
1. **ANSI Common Lisp Edge-Case Long Tail (~16.3%)**: Upstream Paul Dietz `ansi-test` stands at `18,332 / 21,907` (`83.7%`) with `711/712` files executing cleanly without crashes or hangs (`conditions` at `38.9%`, `objects` at `71.7%`, `streams` at `75.6%`).
2. **Real Quicklisp Library Long Tail**: `9/10` unmodified libraries load via `asdf:load-system` and `8/10` pass smoke checks; full runtime encoder generation in `babel` (`named-lambda`), deep AMOP metaclasses in `closer-mop` (`closer-mop-shared.lisp`), `cl-ppcre/test` fixture path resolution (`FILE-ERROR`), real `dlopen`/native shared-library `CFFI` calls, and shared-heap multi-threaded lock contention (RUCL uses isolated-heap actor workers + shared cell refs) are not yet on par with SBCL.
3. **Scalar Heap-Boxed `DoubleFloat` Arithmetic**: While 61-bit `Fixnum`, 32-bit `SingleFloat`, and NEON `F64` vector dot-products execute unboxed in JIT registers, scalar `DoubleFloat` (`0x0007`) is heap-indexed, making allocation-heavy scalar `double-float` loops (`DFLOAT-LOOP-20M`: `151.89 ms` vs `13.17 ms`) ~11.5x slower than SBCL.
4. **x86-64 Live Native Execution**: `x86_64.rs` machine-code emission and `JitRuntimeCtx` offsets are verified locally on macOS ARM64 (`3/3`); live `#[cfg(target_arch = "x86_64")]` execution runs in GitHub Actions on `ubuntu-latest`.
5. **macOS Ad-Hoc Codesigning in Sandboxes**: When `codesign` cannot run in a restricted environment, `save_executable_file` automatically emits an executable `--core-embedded` self-contained launcher pointing to `rucl`; unsandboxed environments produce signed single-file Mach-O binaries.
