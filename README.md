# RUCL — Rust Unified Common Lisp

**RUCL** is a high-performance, ANSI X3.226-1994 Common Lisp implementation written in safe Rust (`MIT OR Apache-2.0`, `#![forbid(unsafe_code)]` at the workspace level), designed with a 3-tier execution engine (AST -> Bytecode VM -> native ARM64 JIT), binary `.fasl` compilation, `SB-EXT:SAVE-LISP-AND-DIE` core images, ASDF/Quicklisp compatibility, and AI-agent-native primitives.

---

## Key Capabilities

### 1. Three-Tier Execution Engine (`:INTERPRET`, `:AUTO`, `:COMPILE`)
- **Tier-0 AST / Closure Interpreter**: Full ANSI dynamic/lexical scoping, closures, macros, and `eval-when`.
- **Tier-1 Bytecode VM (`rucl-vm`)**: Register/stack VM with self-tail-call optimization (`TailCallSelf`), jump threading, dead-code stripping (`strip_unreachable`), superinstruction fusion, and compile-time constant folding (`+`, `-`, `*`, `mod`, `rem`, `logand`, `logior`, `logxor`, `ash`, comparisons, unary predicates, and constant branch elimination).
- **Tier-2 Native ARM64 JIT (`rucl-jit`)**: Automatic hot-function promotion in `:AUTO` mode and eager compilation in `:COMPILE` mode (`SB-EXT:*EVALUATOR-MODE*`, `SB-EXT:FUNCTION-TIER`).
- **64-bit Value & Nursery Arena (`rucl-core`)**: NaN-boxed 64-bit `Value`s, L2-cache bump-allocated nursery with `Vec<Cons>` arena, and Copy-on-Write `snapshot()` / `rollback()` for AI-agent heap branching.

### 2. Upfront Compilation, Static Checks & Binary `.fasl` / Core Images
- **Binary `COMPILE-FILE` & `LOAD` (`RUCLFASL` v1)**:
  - `COMPILE-FILE` emits portable binary `.fasl` files containing interned symbol tables `(package, name, is-keyword)`, `BytecodeChunk`s, `ClosureProto`s, `LambdaList`s, and compiled top-level forms.
  - `LOAD` detects the `RUCLFASL` header and loads precompiled bytecode directly into any fresh VM without re-parsing source.
  - Supports `COMPILE-FILE-PATHNAME` and `WITH-COMPILATION-UNIT` (including cross-file forward-reference resolution).
- **Upfront Static Analysis**:
  - **Undefined global calls**: flagged with `warnings-p = T` (pruned at the end of `WITH-COMPILATION-UNIT` if defined later in the unit).
  - **Static arity checking**: `Op::CallGlobal` call sites checked against known `BytecodeChunk` / `Closure` arity bounds (`warnings-p = T`, `failure-p = T`).
  - **Static type checking**: `(the <type> ...)` and `(declare (type <type> ...))` / `(declare (<type> ...))` checked at compile time (`FIXNUM`, `INTEGER`, `FLOAT`, `NUMBER`, `STRING`, `CHARACTER`, `SYMBOL`, `BOOLEAN`, `CONS`, `LIST`, `NULL`).
  - Diagnostics are inspectable via `(rucl::last-compile-warnings)`.
- **Precompiled Core Images (`RUCLCORE` v1)**:
  - `(sb-ext:save-lisp-and-die "app.core" :toplevel #'main)` saves user packages, globals, compiled functions, macros, `(setf ...)` functions, and loaded ASDF state.
  - `rucl --core app.core` boots a preloaded image and runs its `:toplevel` entrypoint.

### 3. ASDF, UIOP, Quicklisp & SBCL Compatibility
- **ASDF & `QL:QUICKLOAD`**:
  - `ASDF:LOAD-SYSTEM`, `ASDF:COMPILE-SYSTEM`, `ASDF:TEST-SYSTEM`, `ASDF:OPERATE` / `ASDF:OOS` (`LOAD-OP`, `COMPILE-OP`, `TEST-OP`), `:FORCE T`, and `QL:QUICKLOAD`.
  - Automatic mtime-checked `.fasl` caching on system loads, plus out-of-tree `.fasl` cache mirroring via `RUCL_FASL_CACHE` / `Vm::asdf_fasl_cache_dir` and `UIOP:COMPILE-FILE-PATHNAME*`.
- **SBCL Compatibility (`SB-*`)**:
  - Built-in compatibility packages: `SB-EXT`, `SB-THREAD`, `SB-SYS`, `SB-INTROSPECT`, `SB-MOP` (`CLOSER-MOP`), `SB-BSD-SOCKETS`, `SB-SEQUENCE`, `SB-ROTATE-BYTE`, and `UIOP`.
  - Reader conditionals (`#+sbcl`, `#+rucl`, `#+ansi-cl`, `#+unix`, `#+bordeaux-threads`) enabled in `*FEATURES*`.

### 4. Developer & Agent Tooling
- **`rucl` CLI (`crates/rucl-cli`)**: Interactive REPL, `-e`/`--eval`, `--script`, `--load`, `--core <file>`, `--interpret`/`--compile`/`--auto`, and `--agent-eval` JSON sandbox mode.
- **`ruclo` (`crates/ruclo`)**: Zero-execution `.asd` parser generating `ruclo.toml` manifests.
- **`rucll` (`crates/rucll`)**: Dual CST/HIR Common Lisp linter (`rucll [--fix]`).
- **`rucl-mcp` (`crates/rucl-mcp`)**: Model Context Protocol server (`rucl mcp`).

---

## Performance Benchmarks (Observed on Apple Silicon)

### Head-to-Head vs SBCL 2.6.9

1. **Wouldwork AI Planning & Constraint Satisfaction (`benches/wouldwork_bench.lisp`)**
   - **RUCL**: **18.63 ms** total
   - **SBCL 2.6.9**: 46.16 ms total (**RUCL is 2.48x faster**)
   - Highlights: `WW-QUEENS8-1` (**0.89 ms** vs 3.52 ms, **3.96x faster**), `WW-QUEENS8-92` (**9.02 ms** vs 32.60 ms, **3.61x faster**).

2. **Common Lisp Ecosystem Suite (`benches/ecosystem_packages_bench.lisp`)**
   - **RUCL**: **4.796 ms** total (`0.384 ms` Alexandria, `0.396 ms` Split-Seq/Serapeum, `0.277 ms` WHO/Flexi, `0.481 ms` CLOS/MOP/FiveAM)
   - **SBCL 2.6.9**: 7.869 ms total (**RUCL is 1.64x faster**)
   - Highlights: `EDICL WHO/FLEXI` (**5.52x faster**), `CLOS/MOP/FIVEAM` (**3.13x faster**), `BORDEAUX-THREADS` (**1.89x faster**), `EDICL CL-PPCRE` (**1.39x faster**).

3. **Core Microbenchmarks (`make bench`)**
   - `10,000,000 cons + 76 minor GCs`: **8.02 ms** (`0.80 ns/cons`)
   - `1,000,000` tight loop iterations (Tier-1 Bytecode): **480.4 µs** (`0.48 ns/iter`)
   - `Gabriel TAK(18,12,6)` (63,609 calls): **229.6 µs** (`3.6 ns/call`)
   - 50-function module load: `LOAD .fasl` = **73.5 µs** vs `LOAD .lisp` = 153.6 µs (**>2x faster**)

---

## Workspace Layout

| Crate | Purpose |
| :--- | :--- |
| [`crates/rucl-core`](file:///Users/josephus/projects/antigravity/rucl/crates/rucl-core) | 64-bit `Value`, nursery + `Vec<Cons>` arena, CoW snapshots, symbol/package table, numeric tower |
| [`crates/rucl-reader`](file:///Users/josephus/projects/antigravity/rucl/crates/rucl-reader) | ANSI Common Lisp reader, `#+`/`#-` feature conditionals, reader macros |
| [`crates/rucl-vm`](file:///Users/josephus/projects/antigravity/rucl/crates/rucl-vm) | Evaluator, Tier-1 Bytecode Compiler/VM, optimizer, `.fasl`/`.core` codec, ASDF/UIOP/SBCL compat |
| [`crates/rucl-jit`](file:///Users/josephus/projects/antigravity/rucl/crates/rucl-jit) | Tier-2 native ARM64 JIT compiler |
| [`crates/rucl-cli`](file:///Users/josephus/projects/antigravity/rucl/crates/rucl-cli) | `rucl` binary (REPL, `--script`, `--core`, `--eval`, `--agent-eval`, `mcp`, `ruclo`, `rucll`) |
| [`crates/ruclo`](file:///Users/josephus/projects/antigravity/rucl/crates/ruclo) | `.asd` system parser and `ruclo.toml` manifest generator |
| [`crates/rucll`](file:///Users/josephus/projects/antigravity/rucl/crates/rucll) | Dual CST/HIR Common Lisp linter with `--fix` |
| [`crates/rucl-mcp`](file:///Users/josephus/projects/antigravity/rucl/crates/rucl-mcp) | Model Context Protocol (MCP) stdio server |

---

## Quick Start & Verification

```bash
# Build & run all checks (clippy zero-warnings, unit tests, 127 ANSI compliance tests, SBCL oracle)
make check && make test && make test-ansi && make build

# Run core microbenchmarks
make bench

# Run a Lisp file or compiled .fasl / .core image
./target/release/rucl benches/wouldwork_bench.lisp
./target/release/rucl --core app.core
```

See [docs/capabilities-and-benchmarks.md](file:///Users/josephus/projects/antigravity/rucl/docs/capabilities-and-benchmarks.md) and the rest of [`docs/`](file:///Users/josephus/projects/antigravity/rucl/docs/) for detailed architecture, ANSI/SBCL test coverage, and implementation notes.
