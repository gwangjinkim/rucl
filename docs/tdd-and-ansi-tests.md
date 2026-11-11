# TDD & ANSI Common Lisp Compliance Testing Strategy (`docs/tdd-and-ansi-tests.md`)

## 1. Strict TDD Cycle (Red -> Green -> Refactor)

Every feature in `rucl` follows a strict 3-step loop:
1. **Write the Failing Test First:**
   - For Rust VM internals (tagging, arena GC, snapshots, reader spans): write a unit test in the crate's `tests` module.
   - For Common Lisp semantics (special operators, macros, standard functions, condition restarts): add an ANSI compliance test case in `tests/ansi_compliance.rs` (or `.lisp` test files under `tests/ansi/`).
2. **Make It Pass (`make test` & `make test-ansi`):**
   - Write the minimal clean, safe Rust or bootstrap Common Lisp code to pass the test.
3. **Verify Performance & Lints (`make check` & `make bench`):**
   - Ensure zero clippy warnings and zero performance regressions on core operations.

---

## 2. Dual-Layer Test Architecture

### Layer A: Rust Microkernel & Property Tests (`cargo test`)
* **Bit-level `Value` invariants:** Every tag round-trips losslessly (`Fixnum` boundary values $\pm 2^{59}$, `Char` Unicode range, `ShortStr` 0..=6 bytes, inline `ClassId`, `ConsId` nursery vs. old-gen bit).
* **Arena & GC stress tests:** Cyclic lists (`#1=(a . #1#)`), deep recursion, write-barrier correctness (`rplaca`/`rplacd` pointing from old-gen to nursery), and `snapshot()` / `rollback()` state identity.

### Layer B: Paul Dietz `ansi-test` Compliance Suite (`make test-ansi`)
Paul Dietz's `ansi-test` repository is the gold standard for ANSI Common Lisp compliance (~21,700 tests organized by CLHS chapter).
Rather than waiting until the entire language is finished to run `ansi-test` (which relies on a heavy harness), we use a **Progressive ANSI Test Runner**:

1. **Self-Contained `deftest` Macro:**
   We provide a lightweight compatibility macro right in our test runner matching Paul Dietz's exact syntax:
   ```lisp
   (deftest cons.1
     (cons 'a 'b)
     (a . b))
   ```
2. **Chapter-by-Chapter Gateways:**
   As each phase lands, the corresponding chapter of `ansi-test` becomes a mandatory CI gate in `make test-ansi`:
   - **Chapter 3:** Evaluation and Compilation (`special-operators`, `eval`, `macroexpand`)
   - **Chapter 4:** Types and Classes (`typep`, `subtypep`, `coerce`)
   - **Chapter 5:** Data and Control Flow (`setq`, `let`, `flet`, `labels`, `block`, `tagbody`, `catch`, `unwind-protect`, `multiple-value-bind`)
   - **Chapter 6:** Iteration (`do`, `dolist`, `dotimes`, `loop`)
   - **Chapter 7:** Objects (`defclass`, `defgeneric`, `defmethod`, `make-instance`, `slot-value`)
   - **Chapter 8:** Structures (`defstruct`)
   - **Chapter 9:** Conditions (`signal`, `error`, `handler-bind`, `handler-case`, `restart-case`)
   - **Chapter 10–15:** Symbols, Packages, Numbers, Characters, Conses, Arrays
   - **Chapter 16–22:** Strings, Sequences, Hash Tables, Filenames/Streams, Printer/`FORMAT`, Reader

---

## 3. Continuous Microbenchmark Gates (`make bench`)

Every core PR checks four hardware-level metrics:
1. **`bench_cons_nursery`:** Must allocate & traverse 10,000,000 cons cells at `< 2.5 ns / cons`.
2. **`bench_nursery_gc`:** 2 MB nursery minor collection with 5% survival rate must complete in `< 0.25 ms`.
3. **`bench_snapshot_rollback`:** Branching and rolling back a live Lisp world must complete in `< 1.0 ms`.
4. **`bench_tak_fib`:** Recursive function call + fixnum arithmetic (`tak` and `fib(35)`).
