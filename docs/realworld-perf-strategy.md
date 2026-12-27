# Strategy: Beating SBCL on Real-World Library Workloads & GC (`docs/realworld-perf-strategy.md`)

**Date:** 2026-12-26  
**Goal:** Close and surpass SBCL 2.6.9 on real-world unmodified Quicklisp workloads (`PPCRE-LOGS-10K`, `JSON-PARSE-2K`, `ALEXANDRIA-CSV-5K`) while bounding GC pause/allocation strictly inside L2 cache — without sacrificing ANSI compliance, cold ASDF speed, or `#![forbid(unsafe_code)]` outside `rucl-jit`.

---

## 1. Measured Baseline (Apple Silicon ARM64 vs SBCL 2.6.9)

Already ahead:
- **Cold ASDF compile+load (fresh FASL cache):** 19.5×–46.6× faster than SBCL (5 Quicklisp libs).
- **Steady-state microbenchmarks (`bench_steady_state_vs_sbcl.sh`):** **3.00× geomean faster** (8/8 wins; `DFLOAT-LOOP-20M` 14.15×, `FIXNUM-LOOP-50M` 12.01×).
- **Whole-process CLI (`bench_vs_sbcl.sh`):** **5/5 wins** (2.02×–3.24× faster).

Remaining gaps (`scripts/bench_realworld_libs_vs_sbcl.py`, 2026-12-19):

| Workload | RUCL (ms) | SBCL (ms) | Ratio | `(room)` Observations |
| :--- | ---: | ---: | ---: | :--- |
| `FLEXI-UTF8-5K` | **0.97 ms** | 11.55 ms | 11.95× faster | +20K vectors/strings |
| `ALEXANDRIA-CSV-5K` | 4.31 ms | **3.08 ms** | **1.40× slower** | **405,510 nursery conses** (>3× 131K cap), +26.7K vectors, +10K hash tables, **0 GCs** |
| `JSON-PARSE-2K` | 5.51 ms | **3.15 ms** | **1.75× slower** | **433,918 nursery conses**, +12K vectors, +12K hash tables, **0 GCs** |
| `PPCRE-LOGS-10K` | 85.25 ms | **14.29 ms** | **5.96× slower** | **386,022 live vectors/strings**; `scan-only` 28.95 ms, `reg-groups-no-kv` 37.88 ms, `kv-only` 48.10 ms |

---

## 2. Root Causes (Why SBCL Wins These Three)

1. **Unbounded allocation & non-bump heap objects:** Only cons cells use a bump nursery, and GC currently only triggers at `eval_depth == 0 && in_jit_depth == 0` ([lib.rs](file:///Users/josephus/projects/antigravity/rucl/crates/rucl-vm/src/lib.rs#L1942)). Long-running workloads blow past the 2 MB L2-cache budget and leak hundreds of thousands of OS-heap `String`/`Vec`/`LispHashTable` allocations.
2. **Closure-tree & `host_call` boundary overhead in `cl-ppcre`:** Unmodified `cl-ppcre` executes trees of tiny closures calling closures with dynamic bindings and `multiple-value` returns. Crossing the Rust `host_call` ABI boundary adds register spills, dispatch, and context refreshes.
3. **Eager allocation of non-escaping objects:** `subseq` → `string=` / `parse-integer`, regex capture arrays, and small ephemeral `:test #'equal` hash tables are allocated as full heap objects even when they die inside the same loop iteration.

---

## 3. Execution Plan (Ordered by ROI)

### Step 1 — Measure, Don't Guess (`RUCL_PROFILE_HOST_CALLS=1`)
- Add opt-in counters behind `RUCL_PROFILE_HOST_CALLS=1` in `rucl-vm` / `rucl-jit`:
  - Top 15 `host_call` opcodes (count + cumulative time).
  - Top 15 un-JIT'd bytecode chunks / closures executed.
  - Per-workload JIT coverage (`% native calls vs VM vs host_call`).
- **Branch:** `feat/perf-host-call-profiler`
- **Done when:** Running `PPCRE-LOGS-10K`, `JSON-PARSE-2K`, and `ALEXANDRIA-CSV-5K` prints an exact ranked breakdown of where every millisecond goes.

### Step 2 — Eliminate Top Hot `host_call`s & Fuse `subseq` Consumers (`PPCRE-LOGS-10K`)
- Target the top 3–5 hot `host_call` sites identified in Step 1.
- Add compiler/JIT fusions for the hottest string patterns:
  - `(string= (subseq s a b) lit)` → slice compare with zero allocation.
  - `(parse-integer (subseq s a b))` → direct `(parse-integer s :start a :end b)` ASCII scan loop with zero allocation.
- Expand Tier-2 ARM64 (and x86-64) fast paths for `schar`, `char=`, `char<`, `digit-char-p`, and `position`/`find`.
- **Branch:** `perf/ppcre-hot-ops-and-slice-fusion`
- **TDD gate:** ANSI compliance tests for `subseq`, `string=`, `parse-integer` (including `:start`/`:end`, `:junk-allowed`, non-ASCII, and `TYPE-ERROR` cases).
- **Target:** Cut `PPCRE-LOGS-10K` by 2×–4× immediately.

### Step 3 — Monomorphic Inline Caching & Native Closure/MV ABI
- Cache `(expected_closure_id → native_jit_entry)` at indirect call sites used heavily by `cl-ppcre` scanner trees.
- Keep `multiple-value` returns in registers (`x0`, `x1`, count flag) across native-to-native closure calls instead of spilling to `jit_mv_stash` or falling back to `host_call`.
- Pin the closure upvalue/env pointer in a dedicated register across native calls.
- **Branch:** `perf/jit-closure-ic-and-mv-abi`
- **TDD gate:** Differential tests against SBCL on nested closures, dynamic bindings, `multiple-value-bind`, and `unwind-protect`.
- **Target:** Bring `PPCRE-LOGS-10K` ≤ **14 ms** (matching/beating SBCL).

### Step 4 — Safe In-Loop GC Safepoints & Byte-Bump String/Vector Arena
- Add low-cost safepoint checks at loop backedges / function calls when the nursery watermark is hit so long-running functions/loops stay **≤ 131,072 cons cells (2 MB L2)** instead of overflowing to 433K+.
- Introduce a **byte-bump nursery arena** for short-lived strings and small general vectors (plus zero-copy immutable string slices for `subseq` until mutated).
- Reuse GC scratch buffers in `VectorSlab::sweep_unmarked` (`already_free`, `swept`) and replace `HashSet<u64>` (SipHash) in `collect_major_gc_with_extra` with an `U32FxHasher`-backed set/bitset.
- **Branch:** `perf/bump-string-arena-and-safepoint-gc`
- **TDD gate:** Stress tests verifying root preservation across safepoint GC inside tight allocating loops, mutation copy-on-write safety for string slices, and constant `(room)` counts across 10K+ iterations.
- **Target:** Nursery stays ≤ `131,072` cells and live vectors/hash tables stay bounded throughout `bench_realworld_libs_vs_sbcl.py`.

### Step 5 — Fast Small `:test #'equal` Hash Tables (`JSON-PARSE-2K` & `ALEXANDRIA-CSV-5K`)
- Add a compact inline/small-table fast path (e.g., ≤ 8 entries scanned linearly or via 1-word hash mask) for freshly created hash tables so `JSON-PARSE-2K` (12K tables) and `ALEXANDRIA-CSV-5K` (10K tables) avoid full slab/bucket overhead.
- Specialize `:test #'equal` string-key lookup/insertion with FxHash/wyhash + direct byte-slice comparison (no SipHash, no generic `values_equal` dispatch).
- **Branch:** `perf/small-equal-hash-tables`
- **TDD gate:** ANSI hash-table tests (`gethash`, `remhash`, growth/rehash past small threshold, `maphash`, weak hash tables).
- **Target:** `JSON-PARSE-2K` < **3.15 ms** and `ALEXANDRIA-CSV-5K` < **3.08 ms** (4/4 real-world wins vs SBCL).

---

## 4. Verification Gates (Required After Every Step)

1. `make check` — zero clippy warnings, `#![forbid(unsafe_code)]` outside `rucl-jit`.
2. `make test && make test-ansi` — 100% passing unit + ANSI compliance tests.
3. `python3 scripts/bench_realworld_libs_vs_sbcl.py` — checksum parity vs SBCL + record before/after table.
4. `./scripts/bench_steady_state_vs_sbcl.sh` — no regression below `3.00×` geomean.
5. `./scripts/bench_vs_sbcl.sh` — no regression on cold start or whole-process CLI.
6. `(room)` check — confirm bounded nursery, vectors, and hash tables.

---

## 5. Non-Goals

- Do **not** replace the hand-rolled ARM64/x86-64 JIT with LLVM or Cranelift (cold ASDF load speed is a flagship advantage).
- Do **not** specialize benchmark-specific strings or hardcode Quicklisp library logic; every optimization must be general ANSI Common Lisp semantics.
