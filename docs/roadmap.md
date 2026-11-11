# RUCL Incremental Branch & Milestone Roadmap (`docs/roadmap.md`)

Every milestone is developed on its own focused Git branch following TDD (`make test` + `make test-ansi` + `make check`).

---

## Phase 1: Safe Rust Microkernel (`crates/rucl-core`)
- [ ] **Branch `feat/p1-tagged-value`:**
  - 64-bit `Value` representation (`Fixnum`, `ConsId` with nursery bit, `SymbolId`, `Char`, `SingleFloat`, `ShortStr` <= 6 bytes, `InstanceId` with inline 24-bit `ClassId`).
  - Complete unit tests & bit-level property tests.
- [ ] **Branch `feat/p1-cons-arena`:**
  - `ConsArena` with 2 MB L2-cache Nursery (`Vec<Cons>`) + Old Gen (`Vec<Cons>`) + write barrier + bitset mark-sweep.
  - Instant `snapshot()` and `rollback()` (< 1ms branching of live heap state).
  - Microbenchmarks (`make bench`) verifying 1–2 ns `cons`/`car`/`cdr`.
- [ ] **Branch `feat/p1-symbols-packages`:**
  - Interned `SymbolTable`, ANSI packages (`COMMON-LISP`, `COMMON-LISP-USER`, `KEYWORD`, `RUCL-EXT`), symbol value/function/plist cells.
- [ ] **Branch `feat/p1-cst-reader`:**
  - Eclector-inspired CST Reader with byte `Span` tracking, numbers, strings, characters, lists, dotted pairs, `'`, `` ` ``, `,`, `,@`, `#()`, and reader macro table.
  - Parinfer-style parenthesis recovery / structural diagnostics.

## Phase 2: Special Operators, Bytecode Compiler & Fast VM (`crates/rucl-vm`)
- [ ] **Branch `feat/p2-bytecode-isa`:**
  - 32-bit Register VM instruction set, register window stack, multiple-values register buffer (`values`), fuel/allocation limits for deterministic agent sandboxing.
- [ ] **Branch `feat/p2-special-operators`:**
  - All 25 ANSI Special Operators (`quote`, `if`, `progn`, `let`, `let*`, `setq`, `function`, `flet`, `labels`, `macrolet`, `symbol-macrolet`, `block`, `return-from`, `tagbody`, `go`, `catch`, `throw`, `unwind-protect`, `multiple-value-call`, `multiple-value-prog1`, `eval-when`, `load-time-value`, `locally`, `the`, `progv`).
- [ ] **Branch `feat/p2-closures-specials`:**
  - Flat lexical closure upvalues + dynamic (`special`) variable binding stack with automatic `unwind-protect` restoration.
- [ ] **Branch `feat/p2-core-primitives`:**
  - Arithmetic, list (`cons`, `car`, `cdr`, `rplaca`, `rplacd`, `append`, `reverse`, `member`, `assoc`), equality (`eq`, `eql`, `equal`, `equalp`), vectors, strings, hash-tables.

## Phase 3: Self-Hosting Bootstrap & ANSI Compliance (`stdlib/`)
- [ ] **Branch `feat/p3-boot-macros`:**
  - Bootstrap `defmacro`, `defun`, `cond`, `and`, `or`, `when`, `unless`, `case`, `dolist`, `dotimes`, `destructuring-bind`, `setf`, `defstruct`.
- [ ] **Branch `feat/p3-loop-format`:**
  - Port & verify Public Domain CMUCL/SBCL `loop.lisp` and `format.lisp` (with Rust fast-path directives).
- [ ] **Branch `feat/p3-conditions-restarts`:**
  - ANSI Condition System (`signal`, `error`, `cerror`, `handler-bind`, `handler-case`, `restart-case`) + JSON Structured Restart serialization for AI agents.
- [ ] **Branch `feat/p3-clos-mop`:**
  - Closette/SICL bootstrap of CLOS (`defclass`, `defgeneric`, `defmethod`, `make-instance`, standard method combination) + Rust VM Polymorphic Inline Cache (PIC) using inline `ClassId`.

## Phase 4: Cargo-Grade Package Manager, Clippy Linter, SBCL-Compat & AI-Agent Interface
- [ ] **Branch `feat/p4-sbcl-compat`:**
  - Built-in `SB-EXT`, `SB-THREAD`, `SB-SYS`, `SB-MOP`, `SB-GRAY`, `SB-BSD-SOCKETS`, and `SB-INTROSPECT` packages backed by Rust `std` + per-package `#+sbcl` feature shim so existing Quicklisp packages run unmodified.
- [ ] **Branch `feat/p4-cargo-pm-asdf`:**
  - `rucl-pm`: Fast declarative `.asd` + `rucl.toml` parser, Quicklisp/Ultralisp/Git resolver, deterministic `rucl.lock`, and multi-core parallel `.asd` DAG compilation.
- [ ] **Branch `feat/p4-clippy-linter`:**
  - `rucl-lint`: Dual CST + Span-Preserving Macro-Expanded semantic linter (`rucl check` / `rucl lint --fix`), checking arity, `format` strings, `loop` clauses, type-lattice mismatches, $O(N^2)$ `append`-in-loop, and `*earmuffs*` conventions with `rustc`-style diagnostics and JSON AST auto-fixes.
- [ ] **Branch `feat/p4-mcp-server`:**
  - Built-in Model Context Protocol server (`rucl mcp`): `eval_form`, `fork_world`, `commit_world`, `invoke_restart`, `macroexpand`, `introspect_symbol`, `patch_sexp`.
- [ ] **Branch `feat/p4-auto-fuzz-contracts`:**
  - Automatic 5ms micro-fuzzing of newly defined functions against their declared/inferred types.

## Phase 5: Typed SSA IR, Cranelift Native JIT/AOT & Polyglot FFI
- [ ] **Branch `feat/p5-ssa-type-inference`:**
  - `rucl-ir` with SBCL-style interval/union type inference & unboxed `Fixnum`/`DoubleFloat` loops.
- [ ] **Branch `feat/p5-cranelift-jit-aot`:**
  - Interactive native compilation (`cranelift-jit`) and standalone binary builder (`cranelift-object`).
- [ ] **Branch `feat/p5-polyglot-ffi`:**
  - Zero-copy pinned SIMD arrays (`Simple-Array Double-Float`) + C, C++, Fortran (`BLAS`/`LAPACK`), and Rust procedural macro bridge.
