# RUCL — Rust Unified Common Lisp

> ANSI X3.226-1994 Common Lisp in safe Rust with a custom ARM64/x86-64 JIT, time-travel MCP debugging for AI agents, and 19–46× faster cold ASDF loads than SBCL.

`MIT OR Apache-2.0` · `#![forbid(unsafe_code)]` across 8 of 9 crates (executable JIT page mapping isolated in `rucl-jit`) · **21,933 / 21,934** upstream Paul Dietz `ansi-test` passing · **10/10** unmodified Quicklisp libraries smoke-passing.

### Install & Try in 30 Seconds

```bash
# Build from source (requires Rust stable)
git clone https://github.com/gwangjinkim/rucl.git && cd rucl
cargo build --release -p rucl-cli

# Launch interactive REPL or Slynk TCP server for Emacs SLY/SLIME
./target/release/rucl
./target/release/rucl --slynk 4005

# Run the flagship demos
./target/release/rucl examples/01_human_debugger_demo.lisp
./examples/02_agent_time_travel_mcp.sh
./target/release/rucl examples/03_sbcl_http_and_standalone_exe.lisp
```

**Plug into any MCP-compatible AI coding agent (`mcp.json`):**

```json
{
  "mcpServers": {
    "rucl": {
      "command": "/absolute/path/to/rucl/target/release/rucl",
      "args": ["mcp"]
    }
  }
}
```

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

### End-to-End Script Runs (`./scripts/bench_vs_sbcl.sh`, median of 3 runs)

| Benchmark | RUCL (`target/release/rucl`) | SBCL 2.6.9 | Speedup |
| :--- | ---: | ---: | ---: |
| **Gabriel + Fib + Rationals** (`benches/gabriel_bench.lisp`) | **6.37 ms** | 15.71 ms | **2.47x faster** |
| **Wouldwork AI Planner** (`benches/wouldwork_bench.lisp`) | **36.82 ms** | 74.37 ms | **2.02x faster** |
| **Ecosystem Suite** (`benches/ecosystem_packages_bench.lisp`) | **31.73 ms** | 70.78 ms | **2.23x faster** |
| **Real-World App Suite** (`benches/realworld_app_bench.lisp`) | **24.56 ms** | 82.32 ms | **3.35x faster** |
| **Cold Start (`(+ 1 2)`)** | **6.09 ms** | 12.31 ms | **2.02x faster** |

### Pure In-Process Steady-State Compute (`./scripts/bench_steady_state_vs_sbcl.sh`, excl. startup & compile)

| Benchmark | RUCL (`ms`) | SBCL 2.6.9 (`ms`) | RUCL vs SBCL |
| :--- | ---: | ---: | ---: |
| `DFLOAT-LOOP-20M` / `FIXNUM-LOOP-50M` | **0.97 / 3.49** | 13.73 / 41.66 | **14.17x / 11.94x faster** |
| `CONS-TRAV-5M` / `CLOS-DISPATCH-500K` | **1.48 / 1.62** | 5.53 / 4.53 | **3.75x / 2.80x faster** |
| `VECTOR-SIEVE-100K` / `FIB-35` | **1.83 / 40.47** | 3.25 / 61.61 | **1.77x / 1.52x faster** |
| `HASH-TABLE-100K` / `TAK-200` | **2.39 / 16.17** | 3.12 / 17.34 | **1.30x / 1.07x faster** |
| **Geometric Mean (all 8 steady-state kernels — 8/8 wins)** | — | — | **`3.01x` faster than SBCL 2.6.9** |

### Honest Real-World Quicklisp Workloads (`scripts/bench_realworld_libs_vs_sbcl.py`, verified checksums)

| Workload | RUCL (`ms`) | SBCL 2.6.9 (`ms`) | RUCL vs SBCL |
| :--- | ---: | ---: | ---: |
| `ASDF` cold compile+load (5 libs, fresh FASL cache) | **7.1–40.8 ms** | 139.9–1838.3 ms | **19.8x–47.2x faster** |
| `FLEXI-UTF8-5K` (`flexi-streams` UTF-8 round-trip) | **1.05 ms** | 11.40 ms | **10.81x faster** |
| `JSON-PARSE-2K` (nested parser + `equal` hash tables) | **2.90 ms** | 3.13 ms | **1.08x faster** |
| `ALEXANDRIA-CSV-5K` (`alexandria` + `split-sequence`) | 4.14 ms | **3.14 ms** | *1.32x slower* |
| `PPCRE-LOGS-10K` (`cl-ppcre` regex log pipeline) | 47.93 ms | **14.41 ms** | *3.33x slower* |
| **Geometric Mean (all 4 real-world workloads)** | — | — | **`1.28x` faster than SBCL 2.6.9** |

**Known Boundaries (where SBCL is still ahead):**
- Allocation-heavy long-running loops/functions do not yet trigger automatic in-loop nursery GC safepoints (GC currently runs at top-level `eval_depth == 0` boundaries).
- `cl-ppcre` regex loops, `equal` hash-table churn, and escaping scalar `double-float` paths still have clear optimization headroom.
- Threading uses isolated-heap actor workers rather than SBCL's shared-heap model; CFFI excludes variadic varargs and by-value C structs.

**Real-World Readiness Corpora (Tiers 1–6):**
- **Upstream Paul Dietz `ansi-test`**: **`712/712` files OK** (`0` file errors, `0` crashes, `0` timeouts), **`21,933 / 21,934` passing (`100.0%` of valid tests; 23/24 chapters at `100.0%`, `objects` `862/863` where the sole remaining test `CLASS-04.ERROR.3` is an upstream `ansi-test` typo calling undefined `s1-w` which also signals `UNDEFINED-FUNCTION` on SBCL)** (`make test-ansi`: `150 passed; 0 failed`; `beyond-ansi`: `284/288`)
- **Real Unmodified Quicklisp Matrix**: **`10/10` loaded via `asdf:load-system`**, **`10/10` smoke-passing** (`trivial-features`, `alexandria`, `split-sequence`, `trivial-gray-streams`, `babel`, `flexi-streams`, `cl-ppcre`, `bordeaux-threads`, `closer-mop`, `fiveam`), **`3` upstream test suites passing** (`split-sequence/tests`, `trivial-gray-streams-test`, `flexi-streams-test`)
- **Tier 4–6 Production Gates**: **10,000-request Quicklisp + Major-GC stress** (`1.07s`, constant live heap `157,772` conses / `244` CLOS instances, `4` Bordeaux-Threads CLOS workers, `200/200` `sb-bsd-sockets` HTTP loopback), **real `dlopen`/`dlsym` CFFI** (`libsqlite3`, `libz`, `libc`, `libm`), **live Emacs `--batch` TCP Slynk debugging**, and **live `x86_64` Rosetta 2 native JIT verification** (`7/8` steady-state kernels running native `x86_64` JIT: `Aref`/`SetElem`, `CallGeneric`, `InstanceSlotGet`, `ConsStep`, `GetGlobal`/`SetGlobal`). See [docs/launch-scorecard.md](file:///Users/josephus/projects/antigravity/rucl/docs/launch-scorecard.md) and [docs/sbcl-performance-analysis.md](file:///Users/josephus/projects/antigravity/rucl/docs/sbcl-performance-analysis.md).

**Core Microbenchmarks (`make bench`):**
- `10,000,000 cons + 76 minor GCs`: **7.81 ms** (**0.78 ns/cons**, `old_len: 304`)
- `Gabriel TAK(18,12,6)` (63,609 calls, Tier-1 Bytecode): **325.2 µs** (**5.1 ns/call**)
- `1,000,000 Loop Iterations` (Tier-1 Bytecode): **834.6 µs** (**0.83 ns/iter**)
- `10,000 Heap Snapshot + Rollback cycles`: **1.370 s** (**137.0 µs/cycle**)
- `50-fn module`: `COMPILE-FILE` = **781.7 µs**, `LOAD .lisp` = **445.0 µs**, `LOAD .fasl` = **77.9 µs** (**5.7x faster** than source load)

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

## Verification & Project Scaffolding (`ruclo`)

```bash
# Run all checks, tests, ANSI suite, release build, and SBCL benchmarks
make launch-gate

# Reproduce steady-state and real-world Quicklisp comparisons
./scripts/bench_steady_state_vs_sbcl.sh
python3 scripts/bench_realworld_libs_vs_sbcl.py

# Scaffold, lint, test, and build a standalone Common Lisp binary
./target/release/rucl ruclo new ./hello-app
./target/release/rucl ruclo check ./hello-app
./target/release/rucl ruclo test ./hello-app
./target/release/rucl ruclo build ./hello-app -o ./hello-bin
```

See [docs/launch-scorecard.md](file:///Users/josephus/projects/antigravity/rucl/docs/launch-scorecard.md), [docs/launch-kit.md](file:///Users/josephus/projects/antigravity/rucl/docs/launch-kit.md), [docs/capabilities-and-benchmarks.md](file:///Users/josephus/projects/antigravity/rucl/docs/capabilities-and-benchmarks.md), and [`docs/`](file:///Users/josephus/projects/antigravity/rucl/docs/) for full verification gates and architecture details.
