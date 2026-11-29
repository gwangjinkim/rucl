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

## 4. Benchmarks & Verification (Apple Silicon ARM64, `2026-11-29`)

### Head-to-Head vs SBCL 2.6.9 (`./scripts/bench_vs_sbcl.sh`, median of 3 runs)

| Benchmark | RUCL (`target/release/rucl`) | SBCL 2.6.9 | Speedup |
| :--- | ---: | ---: | ---: |
| Gabriel + Fib + Rationals (`benches/gabriel_bench.lisp`) | 8.41 ms | 17.23 ms | 2.05x |
| Wouldwork AI Planner (`benches/wouldwork_bench.lisp`) | 37.42 ms | 71.61 ms | 1.91x |
| Ecosystem Suite (`benches/ecosystem_packages_bench.lisp`) | 34.74 ms | 69.64 ms | 2.00x |
| Real-World App Suite (`benches/realworld_app_bench.lisp`) | 26.56 ms | 81.01 ms | 3.05x |
| Cold Start (`(+ 1 2)`) | 5.92 ms | 12.11 ms | 2.04x |

### Test & Lint Gates

| Suite | Scope | Status |
| :--- | :--- | :--- |
| `make check` | `cargo clippy --workspace --all-targets -- -D warnings` | 0 warnings |
| `make test-ansi` | ANSI X3.226-1994 compliance suite (`ansi_compliance.rs`) | 136 / 136 passing |
| `quicklisp_top20_gate.rs` | Top-20 Quicklisp / SBCL idioms (Alexandria, Gray, Babel, MOP, CFFI, BT, Sockets, Sprof) | 4 / 4 passing |
| `sbcl_differential.rs` | Live differential oracle vs SBCL 2.6.9 across tiers, CLOS, compiler, restarts & threads | 6 / 6 passing |
| `launch_agent_debugger_gate.rs` | Full autonomous MCP JSON-RPC 2.0 time-travel debug/patch/replay/commit workflow | 1 / 1 passing (`< 50ms`) |
| `make test` | Full 9-crate workspace unit & integration suite | 100% passing |
