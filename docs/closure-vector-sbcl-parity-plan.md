# SBCL-Parity Closures, Inline Vectors & Native `RUCL-REGEX` Plan

**Branch:** `feat/sbcl-parity-closures-and-regex` (branched from `perf/unchecked-upvals` @ `6332832`)

## Current Verified Baseline (vs SBCL 2.6.9)
- **Pure steady-state (8/8 wins):** **`3.01×` geomean** (`DFLOAT-LOOP-20M` `13.80×`, `FIXNUM-LOOP-50M` `11.94×`, `CONS-TRAV-5M` `3.79×`, `FIB-35` `1.53×`)
- **Cold ASDF compile + load (5 libs):** **`19.6×–47.9×` faster**
- **Real-world Quicklisp (3/4 wins):** **`1.44×` geomean**
  - `FLEXI-UTF8-5K`: **`0.94 ms`** vs `11.41 ms` (**`12.10×` faster**)
  - `JSON-PARSE-2K`: **`3.05 ms`** vs `3.19 ms` (**`1.05×` faster**)
  - `ALEXANDRIA-CSV-5K`: **`3.04 ms`** vs `3.06 ms` (**`1.01×` faster**)
  - `PPCRE-LOGS-10K`: **`41.13 ms`** vs `14.08 ms` (*2.92× slower*, down **−51.7%** from `85.25 ms`)

---

## Part A: General Compiler & VM Parity with SBCL (Unmodified Quicklisp `cl-ppcre` & All CL Code)

Directly derived from comparing SBCL 2.6.9's ARM64 disassembly against RUCL's emitted ARM64:

### Step A1 — Flat Inline Immutable Captures *(Highest Multiplier)*
- **Problem:** `GET_UPVAL` is still **4 instructions / 2 dependent loads** (`cur_upvals_ptr → cell_id → lexical_cells[cell_id]`), and every immutable capture allocates a `BOX_LOCAL` cell.
- **Design:** Identify captures that are never mutated (`Op::SetUpval` / `Op::SetCellLocal` absent). Store their raw `Value` inline inside a contiguous capture slice attached to `JitClosureDesc`.
- **Expected gain:** `GET_UPVAL` drops from **4 instr / 2 loads → 1 instr / 1 load** (`ldr rd, [base, #off]`), matching SBCL's inline closure capture.

### Step A2 — Pinned `LEXENV` Register ABI in ARM64
- **Problem:** Every `JitOp::CallIndirect` (`try_closure`) saves/restores `cur_closure_idx` and `cur_upvals_ptr` across `x28` and `[sp]` (8 memory ops per hop).
- **Design:** Dedicate a callee-saved ARM64 register for `upvals_ptr` (`LEXENV`). Calling a closure becomes `mov x_lexenv, x13; blr x15` with zero `x28` save/restore memory traffic.

### Step A3 — Inline ARM64 Vector Bump-Pool (`MAKE-ARRAY`, `len <= 32`)
- **Problem:** `cl-ppcre:scan` allocates 3 small vectors per call (`~102K` calls in `PPCRE-LOGS-10K`). Even with the fast `host_call` path (`18d10e5`), each still crosses the ARM64 → Rust boundary.
- **Design:** Mirror RUCL's L2-cache `Cons` nursery and `f64` arena: bump-allocate small `General` vectors directly in generated ARM64 (~5 instructions, `stp` zero/NIL fill, append `JitVecDesc`).

### Step A4 — Cloned-Chunk Closure-Chain Inlining (Production Version of `perf/closure-graph-pe`)
- **Lesson from `753b815`:** Clearing `jit_entries[bc_idx] = 0` on a shared chunk forces indirect callers back to `host_call`.
- **Design:** Clone a fresh `BytecodeChunk` at `new_bc_idx`, point only the specialized closure at it, and fold immutable captured immediates *and* captured closure callees (`(get-upval next-fn) (call-indirect 1)` → direct `bl` / inlined body).

### Step A5 — Cross-Closure Type Propagation *(Follow-On)*
- Propagate `(declare (type simple-string ...) (type fixnum ...))` across `flet`/`labels`/closure boundaries to eliminate redundant runtime tag checks.

---

## Part B: Independent Native Safe-Rust Regex Package (`RUCL-REGEX`)

A **separate, honest, non-shadowing** package designed for applications that want **pure-Rust regex throughput (~10×–25× faster than SBCL + `cl-ppcre`)** without touching Quicklisp's `CL-PPCRE`.

### Package Contract (`RUCL-REGEX`, `#![forbid(unsafe_code)]`)
Reuses RUCL's existing zero-dependency, pure safe-Rust regex engine in `crates/rucl-vm/src/ecosystem_intrinsics.rs` (`compile_cached_regex`, `find_into_slice`, `AsciiSlice`, stack-allocated captures):
- **`(rucl-regex:compile pattern &key case-insensitive)`** — compiles & caches regex pattern; returns a reusable scanner value.
- **`(rucl-regex:match-p regex target &key start end)`** — zero-allocation boolean match test (`T` / `NIL`).
- **`(rucl-regex:scan regex target &key start end)`** — returns `(values match-start match-end reg-starts reg-ends)` or `NIL`.
- **`(rucl-regex:replace-all regex target replacement)`** — single-pass safe-Rust replacement.
- **`(rucl-regex:split regex target)`** — returns list of split substrings (reusing CoW `StringSlice` when `rucl:*cow-slices*` is `T`).

### Future Backend Upgrade
- Add a literal-prefix fast filter (SIMD / `memchr`-style scan) and linear-time NFA/DFA path for guaranteed `O(n)` matching without catastrophic backtracking.

---

## Verification & Rollout Gates
Every commit on this series must pass:
1. `make check` — zero Clippy warnings, `#![forbid(unsafe_code)]` outside `rucl-jit`.
2. Targeted TDD unit tests for each new construct.
3. `make test-ansi` — 150/150 passing.
4. Exact before/after benchmarks vs SBCL 2.6.9 (`bench_realworld_libs_vs_sbcl.py`, `bench_steady_state_vs_sbcl.sh`) with verified checksums.
