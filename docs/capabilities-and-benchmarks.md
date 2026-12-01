# RUCL Capabilities, Compiler Pipeline & Benchmarks

This document summarizes the implemented and verified capabilities of **RUCL** across Phases 1–6 (runtime, compiler elaboration, dual-arch JIT, CLISP+SLY REPL, MCP time-travel server, SBCL/OS integration, and standalone project toolchain).

---

## 1. Execution & Memory Architecture

- **Safe Rust Core (`Cargo.toml`)**: 9 workspace crates on Rust Edition 2024 with `unsafe_code = "forbid"` at workspace level (`rucl-jit` isolates executable JIT `mmap`/`mprotect` pages) and `clippy::all = "deny"`.
- **Tagged 64-bit `Value` (`rucl-core`)**: 61-bit inline fixnums, Unicode chars, `NIL`/`T`/symbols, short inline strings (`<= 6` UTF-8 bytes), inline `f32`, heap `f64`, bignums, exact rationals, complex numbers, specialized vectors, hash tables, structs, CLOS instances with 24-bit inline `ClassId`, and closures.
- **L2-Cache Nursery + Mark-Sweep Major GC (`rucl-core`, `rucl-vm`)**:
  - Fast bump-allocated nursery with generational minor GC (`10,000,000 cons + 76 minor GCs` in `7.86 ms`, `0.79 ns/cons`).
  - Full Major GC reclaiming old-gen conses, vectors/strings, heap numbers, CLOS instances, and unreachable closures/bytecode chunks; supports `SB-EXT:MAKE-WEAK-POINTER`, weak hash tables (`:weakness :key/:value/:key-or-value`), and `SB-EXT:FINALIZE`.
  - Complete `VmSnapshot` (`timeline.rs`) capturing heap, closures, bytecode chunks, CLOS classes, generics, lexical cells, and FFI buffers for agent branching and time travel.
- **Three-Tier Execution (`rucl-vm`, `rucl-jit`)**:
  - **Tier-0**: AST/closure evaluator (`:INTERPRET`).
  - **Tier-1**: Bytecode compiler & flat stack/register VM with flow-sensitive interval/union type inference (`compiler_opt.rs`), global `DECLAIM INLINE`/`FTYPE`/`NOTINLINE`, constant folding, superinstructions, and `TailCallSelf`.
  - **Tier-2**: Native ARM64 (`aarch64`) and System V AMD64 (`x86_64`) JIT machine code emitters in `rucl-jit` with `(optimize (safety 0))` tag-check elision and `rustc`-style `--explain-opt` / `--explain-opt-json` diagnostics.

---

## 2. Human Debugger, Slynk & Agentic Time-Travel Engine

- **CLISP + SLY Interactive REPL (`crates/rucl-repl`)**:
  - Suspended-stack live debugger (`:bt`, `:u`/`:d`, `:l`, `:in`, `:r`, `:ret`, `:i`, `TRACE`, `STEP`, breakpoints, stickers) keeping live lexical & boxed cells inspectable/mutable.
  - Built-in **Slynk/Swank TCP server** (`--slynk [port]`) compatible with Emacs SLY/SLIME.
- **Time-Travel Recorder & JSON-RPC 2.0 MCP Server (`crates/rucl-vm/src/timeline.rs`, `crates/rucl-mcp`)**:
  - Deterministic step recording (`trace_record`), `timeline_goto`, `timeline_step_back`, `timeline_step_forward`, `timeline_reverse_watch`, speculative `timeline_fork_and_replay`, `commit_branch`, and `discard_branch`.
  - Span-preserving AST patcher (`patch_sexp`), live-VM linter (`lint_and_fix`), 5ms micro-fuzz contract verifier (`verify_contract`), `xref`, and `disassemble`.

---

## 3. Production SBCL Compatibility & Standalone Toolchain

- **OS, Concurrency & FFI (`crates/rucl-vm/src/os_compat.rs`, `threads.rs`, `sbcl.rs`)**:
  - Real `std::thread`-backed `SB-THREAD`, `SB-CONCURRENCY`, and `BORDEAUX-THREADS`/`BT` with a pooled worker VM runtime, fingerprinted `RUCLCORE` image cache, dirty-tracked globals, and cross-thread shared mutable lexical closure cells.
  - `SB-EXT:RUN-PROGRAM`, `SB-POSIX`, `SB-BSD-SOCKETS` (`FD-STREAM`), `SB-GRAY` (`TRIVIAL-GRAY-STREAMS`), `SB-MOP` (`CLOSER-MOP`), `SB-CLTL2`, `SB-SPROF`, `SB-INTROSPECT`, `SB-SYS`, `SB-ALIEN`, and `CFFI`.
- **`ruclo` Project Manager & Executables (`crates/ruclo`, `crates/rucl-cli`, `crates/rucl-vm/src/fasl.rs`)**:
  - `SB-EXT:SAVE-LISP-AND-DIE :executable t` embeds compiled `RUCLCORE` payloads cleanly into runnable standalone executables.
  - `rucl ruclo new|add|check|test|run|build|lock|install|update` manages `ruclo.toml`, `.asd`, and `ruclo.lock` end-to-end.

---

## 4. Benchmarks & Verification (Apple Silicon ARM64, `2026-11-30`)

### Whole-Process CLI Scripts vs SBCL 2.6.9 (`./scripts/bench_vs_sbcl.sh`, median of 3 runs)

| Benchmark | RUCL (`target/release/rucl`) | SBCL 2.6.9 | Speedup |
| :--- | ---: | ---: | ---: |
| Gabriel + Fib + Rationals (`benches/gabriel_bench.lisp`) | 8.58 ms | 16.94 ms | 1.97x |
| Wouldwork AI Planner (`benches/wouldwork_bench.lisp`) | 37.83 ms | 71.65 ms | 1.89x |
| Ecosystem Suite (`benches/ecosystem_packages_bench.lisp`) | 35.71 ms | 66.34 ms | 1.86x |
| Real-World App Suite (`benches/realworld_app_bench.lisp`) | 25.85 ms | 78.97 ms | 3.05x |
| Cold Start (`(+ 1 2)`) | 6.14 ms | 13.11 ms | 2.14x |

### Pure Steady-State Compute vs SBCL 2.6.9 (`./scripts/bench_steady_state_vs_sbcl.sh`, excl. startup & compile)

| Benchmark | RUCL (`ms`) | SBCL 2.6.9 (`ms`) | RUCL vs SBCL |
| :--- | ---: | ---: | ---: |
| `CLOS-DISPATCH-500K` | 1.57 ms | 4.38 ms | **2.79x** |
| `VECTOR-SIEVE-100K` | 2.04 ms | 3.19 ms | **1.57x** |
| `FIB-35` | 39.68 ms | 59.16 ms | **1.49x** |
| `HASH-TABLE-100K` (zero-FFI inline ARM64 open-addressed probe) | 2.29 ms | 3.14 ms | **1.37x** |
| `TAK-200` | 15.89 ms | 16.80 ms | **1.06x** |
| `FIXNUM-LOOP-50M` | 41.33 ms | 40.50 ms | **0.98x** |
| `CONS-TRAV-5M` | 5.69 ms | 5.32 ms | **0.93x** |
| `DFLOAT-LOOP-20M` (6-FADD unrolled + exact-dyadic NEON `FADD.2D`) | 14.52 ms | 13.32 ms | **0.92x** (`10.5x` faster than boxed; `0.92 ms` on dyadic steps) |

Geometric mean steady-state speed across all 8 kernels vs SBCL: **`1.30x` (30% faster than SBCL 2.6.9 overall)**. See [docs/sbcl-performance-analysis.md](file:///Users/josephus/projects/antigravity/rucl/docs/sbcl-performance-analysis.md) for the source-, assembler-, and disassembly-level breakdown comparing SBCL 2.6.9 vs RUCL.

### Test & Real-World Corpus Gates (Tiers 1–6)

| Suite | Scope | Status |
| :--- | :--- | :--- |
| `make check` | `cargo clippy --workspace --all-targets -- -D warnings` | 0 warnings |
| `make test-ansi` | Internal ANSI X3.226-1994 suite (`ansi_compliance.rs`) | 147 / 147 passing (`aarch64` & `x86_64` Rosetta 2) |
| `scripts/run_upstream_ansi_test.py --all` | Upstream Paul Dietz `ansi-test` (24 chapters) | `711/712` files OK, `18,332 / 21,907` (`83.7%`, `0` crashes) |
| `scripts/run_real_quicklisp_matrix.py` | 10 unmodified upstream Quicklisp repos via ASDF | `9/10` loaded, `8/10` smoke PASS, `3` upstream test suites PASS |
| `quicklisp_top20_gate.rs` | Top-20 Quicklisp / SBCL idioms | 4 / 4 passing |
| `sbcl_differential.rs` | Live differential oracle vs SBCL 2.6.9 across tiers, CLOS, compiler, restarts & threads | 6 / 6 passing |
| `launch_agent_debugger_gate.rs` | Full autonomous MCP JSON-RPC 2.0 time-travel debug/patch/replay/commit workflow | 1 / 1 passing |
| `scripts/run_tier4_stress.py` (`--stress` & `--http`) | 10,000 Quicklisp request cycles across 5 Major-GC epochs + 4 Bordeaux-Threads CLOS workers + 200 HTTP loopback requests | `1.07s`, constant `157,772` old conses & `244` CLOS instances, `THREADS_OK`, `HTTP_LOOPBACK_OK count=200` |
| `native_ffi_tier5.rs` (`dlopen`/`dlsym`) | Dynamic C ABI FFI against system `libsqlite3`, `libz`, `libc`, `libm` | 1 / 1 passing (`aarch64` & `x86_64` Rosetta 2) |
| `scripts/run_tier5_sly_test.py` | Live `/opt/homebrew/bin/emacs --batch` TCP Slynk session + debugger inspection & recovery | All 9 Slynk RPC checks passing |
| `x86_64-apple-darwin` Rosetta 2 | Live cross-compiled `x86_64` native JIT (`rucl-jit`), `ansi_compliance`, `bytecode_and_jit`, `native_ffi_tier5` | 100% passing (`7+4`, `147/147`, `20/20`, `1/1`) |
| `make test` | Full 9-crate workspace unit & integration suite | 100% passing |
