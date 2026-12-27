# RUCL Incremental Branch & Milestone Roadmap (`docs/roadmap.md`)

Every milestone is developed on its own focused Git branch following TDD (`make test` + `make test-ansi` + `make check`).

---

## Phase 1: Safe Rust Microkernel (`crates/rucl-core`)
- [x] **Branch `feat/p1-tagged-value`:**
  - 64-bit `Value` representation (`Fixnum`, `ConsId` with nursery bit, `SymbolId`, `Char`, `SingleFloat`, `ShortStr` <= 6 bytes, `InstanceId` with inline 24-bit `ClassId`).
  - Complete unit tests & bit-level property tests.
- [x] **Branch `feat/p1-cons-arena`:**
  - `ConsArena` with 2 MB L2-cache Nursery (`Vec<Cons>`) + Old Gen (`Vec<Cons>`) + write barrier + bitset mark-sweep.
  - Instant `snapshot()` and `rollback()` (< 1ms branching of live heap state).
  - Microbenchmarks (`make bench`) verifying 1–2 ns `cons`/`car`/`cdr`.
- [x] **Branch `feat/p1-symbols-packages`:**
  - Interned `SymbolTable`, ANSI packages (`COMMON-LISP`, `COMMON-LISP-USER`, `KEYWORD`, `RUCL-EXT`), symbol value/function/plist cells.
- [x] **Branch `feat/p1-cst-reader`:**
  - Eclector-inspired CST Reader with byte `Span` tracking, numbers, strings, characters, lists, dotted pairs, `'`, `` ` ``, `,`, `,@`, `#()`, and reader macro table.
  - Parinfer-style parenthesis recovery / structural diagnostics.

## Phase 2: Special Operators, Bytecode Compiler & Fast VM (`crates/rucl-vm`)
- [x] **Branch `feat/p2-bytecode-isa`:**
  - 32-bit Register/Stack VM instruction set, register window stack, multiple-values register buffer (`values`), fuel/allocation limits for deterministic agent sandboxing.
- [x] **Branch `feat/p2-special-operators`:**
  - All 25 ANSI Special Operators (`quote`, `if`, `progn`, `let`, `let*`, `setq`, `function`, `flet`, `labels`, `macrolet`, `symbol-macrolet`, `block`, `return-from`, `tagbody`, `go`, `catch`, `throw`, `unwind-protect`, `multiple-value-call`, `multiple-value-prog1`, `eval-when`, `load-time-value`, `locally`, `the`, `progv`).
- [x] **Branch `feat/p2-closures-specials`:**
  - Flat lexical closure upvalues + dynamic (`special`) variable binding stack with automatic `unwind-protect` restoration.
- [x] **Branch `feat/p2-core-primitives`:**
  - Arithmetic, list (`cons`, `car`, `cdr`, `rplaca`, `rplacd`, `append`, `reverse`, `member`, `assoc`), equality (`eq`, `eql`, `equal`, `equalp`), vectors, strings, hash-tables.

## Phase 3: Self-Hosting Bootstrap & ANSI Compliance (`stdlib/`)
- [x] **Branch `feat/p3-boot-macros`:**
  - Bootstrap `defmacro`, `defun`, `cond`, `and`, `or`, `when`, `unless`, `case`, `dolist`, `dotimes`, `destructuring-bind`, `setf`, `defstruct`.
- [x] **Branch `feat/p3-loop-format`:**
  - Port & verify `loop` and `format` (with Rust fast-path directives).
- [x] **Branch `feat/p3-conditions-restarts`:**
  - ANSI Condition System (`signal`, `error`, `cerror`, `handler-bind`, `handler-case`, `restart-case`) + JSON Structured Restart serialization for AI agents.
- [x] **Branch `feat/p3-clos-mop`:**
  - Bootstrap of CLOS (`defclass`, `defgeneric`, `defmethod`, `make-instance`, `slot-value`) + Rust VM Polymorphic Inline Cache (PIC) using inline `ClassId`.

## Phase 4: `ruclo` Package Manager, `rucll` Clippy Linter, SBCL-Compat & AI-Agent Interface
- [x] **Branch `feat/p4-sbcl-compat`:**
  - Built-in `SB-EXT`, `SB-THREAD`, `SB-SYS`, `SB-MOP`, `SB-GRAY`, `SB-BSD-SOCKETS`, and `SB-INTROSPECT` packages backed by Rust `std` + per-package `#+sbcl` feature shim so existing Quicklisp packages run unmodified.
- [x] **Branch `feat/p4-ruclo-asdf`:**
  - `ruclo`: Fast declarative `.asd` + `ruclo.toml` parser, Quicklisp/Ultralisp/Git resolver, deterministic `ruclo.lock`, and multi-core parallel `.asd` DAG compilation.
- [x] **Branch `feat/p4-rucll-linter`:**
  - `rucll`: Dual CST + Span-Preserving Macro-Expanded semantic linter (`rucl rucll` / `rucll --fix`), checking arity, `format` strings, `loop` clauses, type-lattice mismatches, $O(N^2)$ `append`-in-loop, and `*earmuffs*` conventions with `rustc`-style diagnostics and JSON AST auto-fixes.
- [x] **Branch `feat/p4-mcp-server`:**
  - Built-in Model Context Protocol server (`rucl mcp`): `eval_form`, `fork_world`, `commit_world`, `invoke_restart`, `macroexpand`, `introspect_symbol`, `patch_sexp`.
- [x] **Branch `feat/p4-auto-fuzz-contracts`:**
  - Automatic 5ms micro-fuzzing of newly defined functions against their declared/inferred types.

## Phase 5: Typed SSA IR, Native JIT/AOT & Polyglot FFI (`crates/rucl-jit`)
- [x] **Branch `feat/p5-ssa-type-inference`:**
  - `rucl-ir` with SBCL-style interval/union type inference & unboxed `Fixnum`/`DoubleFloat` execution.
- [x] **Branch `feat/p5-cranelift-jit-aot`:**
  - Tier-3 C-ABI AOT native code generator & unboxed SSA register execution engine.
- [x] **Branch `feat/p5-polyglot-ffi`:**
  - Zero-copy pinned SIMD arrays (`Simple-Array Double-Float`) + C, C++, Fortran (`BLAS-DDOT` / `BLAS-DAXPY`), and Rust FFI bridge.

## Phase 6: Full ANSI Numerical Tower (`crates/rucl-core` & `crates/rucl-vm`)
- [x] **Branch `feat/p6-numerical-tower`:**
  - Exact `Ratio` fractions (`1/3`, canonical `gcd` reduction and integer demotion), `Bignum` promotion on fixnum overflow (`(expt 2 100)`), `Complex` numbers (`#C(r i)`, canonical demotion when `imag == 0`), bitwise operations (`logand`, `logior`, `logxor`, `lognot`, `ash`), and rounding multiple values (`floor`, `ceiling`, `truncate`, `mod`, `rem`, `gcd`, `lcm`).

## Phase 7: Full CLOS Class Hierarchy & Standard Method Combination (`crates/rucl-vm`)
- [x] **Branch `feat/p7-full-clos`:**
  - Topological Class Precedence List (CPL) inheritance, inherited slot merging, `:accessor` / `:reader` + `(setf (accessor obj) val)`, `:before` / `:after` / `:around` method combinations, `call-next-method`, `next-method-p`, `slot-boundp`, and `typep` across class hierarchies.

## Phase 8: Extended `FORMAT`, `LOOP`, String Streams & Higher-Order Sequences (`crates/rucl-vm`)
- [x] **Branch `feat/p8-stdlib-sequences-streams-format`:**
  - Rich `FORMAT` (`~{...~^...~}` iteration, `~:[false~;true~]` / `~[...~]` conditionals, `~X` / `~B` / `~O` radices), extended `LOOP` (`across`, `always`, `never`, `thereis`, `count`, `maximize`, `minimize`), string streams (`with-output-to-string`, `read-from-string`, `prin1-to-string`, `princ-to-string`), and higher-order sequences (`remove-if-not`, `find-if`, `position-if`, `count-if`, `mapcan`, `coerce`, `multiple-value-list`).

## Phase 9: File I/O, `LOAD`/`COMPILE-FILE`, and Multi-File `ruclo` System Builder (`crates/ruclo` & `crates/rucl-vm`)
- [x] **Branch `feat/p9-ruclo-loader-and-compile-file`:**
  - `with-open-file`, `probe-file`, `load`, `compile-file`, deterministic `ruclo.lock` generation, and `RucloManifest::build_and_load_system` loading multi-file `.asd` systems into a live `Vm`.

## Phase 30: Native Safe-Rust Ecosystem Intrinsics (`crates/rucl-vm`)
- [x] **Branch `feat/p30-ecosystem-intrinsics`:**
  - Native safe-Rust intrinsics for high-volume Quicklisp packages: `CL-BASE64`, `PARSE-NUMBER`, `CL-UTILITIES`, and `GEOHASH`.
  - Non-shadowing package isolation (`is_protected_intrinsic`) so loaded Lisp source code never clobbers fast native intrinsics.
  - Full ANSI/library condition compliance (`PARSE-ERROR`, `TYPE-ERROR`) and multi-value returns.

## Phase 31 (Planned): Beat SBCL on Real-World Quicklisp & GC
- Detailed plan: [docs/realworld-perf-strategy.md](file:///Users/josephus/projects/antigravity/rucl/docs/realworld-perf-strategy.md)
- [ ] **Branch `feat/perf-host-call-profiler`:** Add `RUCL_PROFILE_HOST_CALLS=1` + JIT coverage report.
- [ ] **Branch `perf/ppcre-hot-ops-and-slice-fusion`:** Eliminate top hot `host_call`s and fuse `subseq` → `string=` / `parse-integer`.
- [ ] **Branch `perf/jit-closure-ic-and-mv-abi`:** Monomorphic inline caching for closure calls + register multiple-value ABI.
- [ ] **Branch `perf/bump-string-arena-and-safepoint-gc`:** In-loop GC safepoints, byte-bump string/vector nursery, zero-copy string slices, and GC scratch reuse.
- [ ] **Branch `perf/small-equal-hash-tables`:** Compact small-table fast path + FxHash byte-slice `:test #'equal` specialization.

