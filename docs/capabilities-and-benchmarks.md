# RUCL Capabilities, Compiler Pipeline & Benchmarks

This document summarizes the implemented and verified capabilities of **RUCL** across its runtime, compiler, binary `.fasl`/`.core` toolchain, ASDF/SBCL compatibility layer, and test/benchmark suites.

---

## 1. Execution & Memory Architecture

- **Safe Rust Workspace**: All 8 crates in `Cargo.toml` use Rust Edition 2024 with `unsafe_code = "forbid"` and `clippy::all = "deny"`.
- **Tagged 64-bit `Value` (`rucl-core`)**: Fixnums (60-bit inline), characters, `NIL`/`T`/symbols, floats (`f32` inline / `f64` arena), bignums, exact rationals, strings, vectors, hash tables, structs, CLOS instances, and functions/closures.
- **L2-Cache Nursery + `Vec<Cons>` Arena (`rucl-core`)**:
  - Fast bump-allocated nursery with generational minor GC (`10,000,000 cons + 76 minor GCs` in `8.02 ms`, `0.80 ns/cons`).
  - Copy-on-Write `snapshot()` / `rollback()` for speculative AI-agent heap branching.
- **Three-Tier Execution (`rucl-vm`, `rucl-jit`)**:
  - **Tier-0**: AST/closure evaluator (`:INTERPRET`).
  - **Tier-1**: Bytecode compiler & flat stack/register VM (`Op` ISA with specialized arithmetic, local/const superinstructions, `TailCallSelf`, and `BlockExit` non-local unwinding).
  - **Tier-2**: Native ARM64 JIT (`rucl-jit`) with automatic promotion (`:AUTO`, threshold 128 or loop) and eager compilation (`:COMPILE`, threshold 2).

---

## 2. Upfront Compilation, Optimization & Static Checks

### Binary `.fasl` Pipeline (`crates/rucl-vm/src/fasl.rs`)
- `(compile-file "foo.lisp" &key output-file)` -> `(values truename warnings-p failure-p)`
- `(compile-file-pathname "foo.lisp" &key output-file)` -> default `.fasl` pathname
- `(load "foo.fasl")`: Automatically detects the `RUCLFASL` v1 magic header in `load_file_with_context` and installs `FaslRecord::Defun` (including `(setf sym)` functions), runs compiled `EvalChunk` top-level code, and evaluates `EvalForm` declarations (`defpackage`, `in-package`, `defmacro`, `defvar`, `defparameter`, `defconstant`, `defstruct`, `defclass`, `defgeneric`, `defmethod`, `export`).

### Compile-Time Optimizer (`optimize_chunk_with` in `crates/rucl-vm/src/bytecode.rs`)
- **Constant Folding**:
  - Fixnum binary ops: `+`, `-`, `*`, `mod`, `rem`, `logand`, `logior`, `logxor`, `ash`, `<`, `<=`, `>`, `>=`, `=`, `eq`, `eql` (with 60-bit fixnum range guards; `truncate`/`floor` preserved for 2-value returns).
  - Unary ops: `not`, `zerop`, `minusp`, `plusp`, `abs`, `integerp`, `symbolp`, `consp`, `listp`, `atom`.
- **Dead-Branch Elimination**: Constant `JumpIfNil` / `JumpIfTruthy` folding followed by `strip_unreachable` removes dead branches before static checking, `.fasl` serialization, or JIT compilation.
- **Control & Superinstruction Peepholes**: `TailCallSelf` conversion, jump threading, jump-to-return, and `AddAssignLocal` / `AddConstAssignLocal` / `SubConstAssignLocal` / `JumpIfNot*Local*` fusion.

### Upfront Static Diagnostics (`compile_file_to_fasl` & `WITH-COMPILATION-UNIT`)
- **Undefined Global Function Detection**: Traverses `BytecodeChunk`s and nested `closure_protos` for `Op::CallGlobal` targeting unbound symbols (`warnings-p = T`).
- **Whole-Unit Forward-Reference Resolution**: `WITH-COMPILATION-UNIT` (`%BEGIN-COMPILATION-UNIT` / `%END-COMPILATION-UNIT` via `unwind-protect`) tracks deferred undefined calls across multiple `compile-file` invocations and prunes warnings for functions defined later in the unit.
- **Static Arity Checking**: Validates `Op::CallGlobal { sym, argc }` against known `BytecodeChunk` (`param_spec` or fixed `arity`) and `Closure` lambda-list bounds (`warnings-p = T`, `failure-p = T`).
- **Static Type Checking**: Infers static types (`FIXNUM`, `INTEGER`, `FLOAT`, `NUMBER`, `STRING`, `CHARACTER`, `SYMBOL`, `BOOLEAN`, `CONS`, `LIST`, `NULL`) and checks `(the <type> <expr>)` plus `setq` assignments to variables declared via `(declare (type <type> ...))` or `(declare (<type> ...))` (`warnings-p = T`, `failure-p = T`).
- **Diagnostic Query**: `(rucl::last-compile-warnings)` returns the list of diagnostic strings.

---

## 3. Core Images (`SB-EXT:SAVE-LISP-AND-DIE`)

- `(sb-ext:save-lisp-and-die path &key toplevel)` writes a `RUCLCORE` v1 binary delta image containing user packages (nicknames, use-lists, exports), global/special variables, compiled bytecode functions and macros, `(setf ...)` functions, `asdf_loaded` system names, current package, and an optional `:toplevel` entrypoint.
- `Vm::load_core_file(path)` and `rucl --core <file>` restore the full VM state and invoke the saved `:toplevel` function.

---

## 4. ASDF, UIOP & Quicklisp

- `ASDF:DEFSYSTEM`, `ASDF:LOAD-SYSTEM` (with `:FORCE T`), `ASDF:COMPILE-SYSTEM`, `ASDF:TEST-SYSTEM`, `ASDF:OPERATE` / `ASDF:OOS` (`LOAD-OP`, `COMPILE-OP`, `TEST-OP`), `ASDF:SYSTEM-RELATIVE-PATHNAME`, `ASDF:SYSTEM-SOURCE-DIRECTORY`, and `QL:QUICKLOAD`.
- Automatic mtime-checked `.fasl` caching on component loads, with fallback to source load if compilation fails.
- Out-of-tree `.fasl` cache mirroring via `RUCL_FASL_CACHE` / `Vm::asdf_fasl_cache_dir` and `UIOP:COMPILE-FILE-PATHNAME*`.

---

## 5. Verification & Test Suites

| Suite | Scope | Status |
| :--- | :--- | :--- |
| `make check` | `cargo clippy --workspace --all-targets -- -D warnings` | 0 warnings |
| `make test-ansi` | ANSI X3.226-1994 compliance suite (`ansi_compliance.rs`) | 127 / 127 passing |
| `compile_file_fasl.rs` | `.fasl` compile/load, arity/type checks, constant folding, `with-compilation-unit`, ASDF cache, out-of-tree cache, `save-lisp-and-die` | 11 / 11 passing |
| `sbcl_differential.rs` | Differential oracle comparing RUCL vs SBCL 2.6.9 (control flow, closures, numeric tower, macros, `.fasl` roundtrip) | 2 / 2 passing |
| `bytecode_and_jit.rs` | Tier-1 bytecode & Tier-2 ARM64 JIT suite | 17 / 17 passing |
| `make test` | Full workspace unit + integration tests | 100% passing |
