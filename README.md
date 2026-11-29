# RUCL — Rust Unified Common Lisp

**RUCL** is a high-performance, ANSI X3.226-1994 Common Lisp implementation written in safe Rust (`MIT OR Apache-2.0`, `#![forbid(unsafe_code)]` across 8 of 9 crates, with executable JIT mapping isolated in `rucl-jit`), built for both human Lisp programmers and autonomous AI coding agents.

---

## Highlights (Phases 1–6)

1. **Three-Tier Execution Engine (`:INTERPRET`, `:AUTO`, `:COMPILE`)**
   - **Tier-0 AST / Closure Evaluator** (`rucl-vm`)
   - **Tier-1 Bytecode Compiler & Register/Stack VM** (`rucl-vm`) with superinstructions, `TailCallSelf`, jump threading, dead-code elimination, constant folding, global `(declaim (inline ...))` expansion, and flow-sensitive interval/union type inference (`rucl-vm/src/compiler_opt.rs`, `rucl-jit`)
   - **Tier-2 Native JIT (`rucl-jit`)**: Native ARM64 (`aarch64`) and System V AMD64 (`x86_64`) machine code generation with inline L2 nursery allocation, `(optimize (safety 0))` tag elision, and `rustc`-style optimization notes (`--explain-opt` / `--explain-opt-json`)
   - **Memory Management (`rucl-core`, `rucl-vm`)**: 64-bit tagged `Value`s, 2 MB L2-cache bump nursery, mark-sweep Major GC across conses/vectors/heap numbers/CLOS instances/closures, weak pointers, weak hash tables (`:weakness :key/:value/:key-or-value`), finalizers, and CoW `snapshot()` / `rollback()`

2. **CLISP-Friendly + SLY-Powerful Debugger & Interactive REPL (`rucl-repl`)**
   - **True Suspended-Stack Debugger**: `:bt`, `:u`/`:d`, `:l`, `:in <form>`, `:r <idx|name>`, `:ret <val>`, `:restart-frame`, `*DEBUGGER-HOOK*`, and `BREAK`/`CERROR`
   - **History, Line Editing & Inspector**: History persistence, multiline parenthesis balance, completions, interactive object inspector (`:i`, `i`), `TRACE`, `STEP`, and inline SLY stickers
   - **Slynk/Swank TCP Server (`rucl --slynk [port]`)**: Ready for Emacs SLY/SLIME, Neovim Conjure, and VS Code Alive

3. **Agentic Time-Travel Debugging & MCP 2.0 (`rucl-mcp`, `rucl-vm/src/timeline.rs`)**
   - **Play Back & Play Forward Execution**: Complete CoW `VmSnapshot` captures (`Closures`, `BytecodeChunks`, `CLOS`, `LexicalCells`, `Ffi`), `timeline_goto`, `timeline_step_back`, `timeline_step_forward`, `timeline_reverse_watch`, `timeline_fork_and_replay`, `commit_branch`, and `discard_branch`
   - **JSON-RPC 2.0 MCP Server (`rucl mcp`)**: `eval_form`, `trace_record`, time-travel scrubbing, `debug_*` live session tools, `fork_world` / `diff_worlds` / `rollback_world` / `commit_world`, span-preserving `patch_sexp`, `lint_and_fix`, `verify_contract`, `introspect_symbol`, `xref`, `macroexpand`, and `disassemble`

4. **Production SBCL Compatibility & OS Integration (`rucl-vm`, `ruclo`, `rucll`)**
   - **Real OS Concurrency**: `SB-THREAD`, `SB-CONCURRENCY` (mailboxes, lock-free-style queues), and `BORDEAUX-THREADS`/`BT` backed by `std::thread`, `Mutex`, `Condvar`, waitqueues, and semaphores
   - **OS, Networking, Streams & Introspection**: `SB-EXT:RUN-PROGRAM`, `SB-POSIX`, `SB-BSD-SOCKETS` (`FD-STREAM`), `SB-GRAY` (`TRIVIAL-GRAY-STREAMS`), `SB-MOP` (`CLOSER-MOP`), `SB-CLTL2`, `SB-SPROF`, `SB-INTROSPECT`, `SB-SYS`, `SB-ALIEN`, and `CFFI`
   - **Standalone Executables & Project Workflow (`ruclo` & `rucl-cli`)**: `SB-EXT:SAVE-LISP-AND-DIE :executable t`, `rucl ruclo new|add|check|test|run|build|lock|install|update`, and `rucll [--fix]`

---

## Observed Performance (Apple Silicon ARM64, Release Build vs SBCL 2.6.9)

Measured via `./scripts/bench_vs_sbcl.sh` (median of 3 whole-process invocations):

| Benchmark | RUCL (`target/release/rucl`) | SBCL 2.6.9 | Speedup |
| :--- | ---: | ---: | ---: |
| **Gabriel + Fib + Rationals** (`benches/gabriel_bench.lisp`) | **8.41 ms** | 17.23 ms | **2.05x faster** |
| **Wouldwork AI Planner** (`benches/wouldwork_bench.lisp`) | **37.42 ms** | 71.61 ms | **1.91x faster** |
| **Ecosystem Suite** (`benches/ecosystem_packages_bench.lisp`) | **34.74 ms** | 69.64 ms | **2.00x faster** |
| **Real-World App Suite** (`benches/realworld_app_bench.lisp`) | **26.56 ms** | 81.01 ms | **3.05x faster** |
| **Cold Start (`(+ 1 2)`)** | **5.92 ms** | 12.11 ms | **2.04x faster** |

**Core Microbenchmarks (`make bench`)**:
- `10,000,000 cons + 76 minor GCs`: **7.86 ms** (**0.79 ns/cons**, `old_len: 304`)
- `Gabriel TAK(18,12,6)` (63,609 calls, Tier-1 Bytecode): **270.3 µs** (**4.2 ns/call**)
- `1,000,000 Loop Iterations` (Tier-1 Bytecode): **749.7 µs** (**0.75 ns/iter**)
- `10,000 Heap Snapshot + Rollback cycles`: **1.241 s** (**124.1 µs/cycle**)
- `50-fn module`: `COMPILE-FILE` = **689.6 µs**, `LOAD .lisp` = **415.6 µs**, `LOAD .fasl` = **68.6 µs** (**6.1x faster** than source load)

---

## Workspace Layout (9 Crates)

| Crate | Purpose |
| :--- | :--- |
| [`crates/rucl-core`](file:///Users/josephus/projects/antigravity/rucl/crates/rucl-core) | 64-bit `Value`, nursery + `Vec<Cons>` arena, CoW snapshots, symbol/package table, numeric tower |
| [`crates/rucl-reader`](file:///Users/josephus/projects/antigravity/rucl/crates/rucl-reader) | ANSI Common Lisp CST reader with `Span` tracking, `#+`/`#-` conditionals, reader macros |
| [`crates/rucl-vm`](file:///Users/josephus/projects/antigravity/rucl/crates/rucl-vm) | Evaluator, Tier-1 Bytecode Compiler/VM, type inference/opt notes, Major GC, time-travel timeline, SBCL compat |
| [`crates/rucl-jit`](file:///Users/josephus/projects/antigravity/rucl/crates/rucl-jit) | Typed SSA IR + Tier-2 ARM64 & System V x86-64 native JIT backends |
| [`crates/rucl-repl`](file:///Users/josephus/projects/antigravity/rucl/crates/rucl-repl) | CLISP+SLY terminal REPL, live frame debugger, inspector, and Slynk/Swank TCP server |
| [`crates/rucl-mcp`](file:///Users/josephus/projects/antigravity/rucl/crates/rucl-mcp) | JSON-RPC 2.0 Model Context Protocol (MCP) stdio server & automated fuzz/contract verifier |
| [`crates/ruclo`](file:///Users/josephus/projects/antigravity/rucl/crates/ruclo) | Cargo-grade project manager (`ruclo.toml`, `ruclo.lock`, `.asd` parser, Quicklisp dist client, exe builder) |
| [`crates/rucll`](file:///Users/josephus/projects/antigravity/rucl/crates/rucll) | Dual CST/HIR Common Lisp linter (`rucll --fix`) |
| [`crates/rucl-cli`](file:///Users/josephus/projects/antigravity/rucl/crates/rucl-cli) | `rucl` binary (REPL, `--script`, `--core`, `--explain-opt`, `--slynk`, `mcp`, `ruclo`, `rucll`) |

---

## Quick Start, Demos & Verification

```bash
# Run all checks, tests, ANSI suite, release build, and SBCL benchmarks
make launch-gate

# Try the interactive CLISP+SLY REPL or start a Slynk server for Emacs
./target/release/rucl
./target/release/rucl --slynk 4005

# Run the flagship demos
./target/release/rucl examples/01_human_debugger_demo.lisp
./examples/02_agent_time_travel_mcp.sh
./target/release/rucl examples/03_sbcl_http_and_standalone_exe.lisp

# Scaffold, lint, test, and build a standalone Common Lisp binary
./target/release/rucl ruclo new ./hello-app
./target/release/rucl ruclo check ./hello-app
./target/release/rucl ruclo test ./hello-app
./target/release/rucl ruclo build ./hello-app -o ./hello-bin
```

See [docs/launch-scorecard.md](file:///Users/josephus/projects/antigravity/rucl/docs/launch-scorecard.md), [docs/capabilities-and-benchmarks.md](file:///Users/josephus/projects/antigravity/rucl/docs/capabilities-and-benchmarks.md), and [`docs/`](file:///Users/josephus/projects/antigravity/rucl/docs/) for full verification gates and architecture details.
