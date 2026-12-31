# RUCL Real-World & `cl-ppcre` JIT Optimization Log

**Branch:** `feat/sbcl-parity-closures-and-regex`
**Verified Peak State:** `547256a` (code identical to `604295c`)
**Oracle:** SBCL 2.6.9 (median of 3 runs, verified checksums: `PPCRE-LOGS-10K = 4345000`, `FLEXI-UTF8-5K = 728750`, `ALEXANDRIA-CSV-5K = 266700`, `JSON-PARSE-2K = 108000`)

---

## 1. Current Verified Peak vs SBCL 2.6.9 (`604295c` / `547256a`)

| Workload | Start (`85.25 ms` baseline) | Peak (`604295c` / `547256a`) | SBCL 2.6.9 | Ratio vs SBCL |
| :--- | ---: | ---: | ---: | ---: |
| `PPCRE-LOGS-10K` | `85.25 ms` | **`36.52–36.66 ms`** | `14.52 ms` | **`2.52×` slower** (−57.2%) |
| `FLEXI-UTF8-5K` | — | **`0.97–0.98 ms`** | `11.36 ms` | **`11.62×–11.88×` faster** |
| `ALEXANDRIA-CSV-5K` | `4.17 ms` | **`2.87–2.88 ms`** | `3.02–3.05 ms` | **`1.05×–1.06×` faster** |
| `JSON-PARSE-2K` | `3.25 ms` | **`2.64–2.70 ms`** | `3.10–3.16 ms` | **`1.17×–1.18×` faster** |
| **Real-world geomean** | — | **`1.54×–1.57×`** | — | **3/4 wins** |
| **Cold ASDF (5 libs)** | — | **`19×–48×` faster** | — | **5/5 wins** |

---

## 2. What Clearly Helped (Kept on Branch)

| Commit | Change | File(s) | Measured Impact |
| :--- | :--- | :--- | :--- |
| `1fb32f5` | Reorder `JitOp::CallIndirect` to check **`0x005` capturing closures first** (zero taken branch) | `arm64.rs` | `PPCRE-LOGS-10K`: `41.13 ms` → **`39.69 ms`** (−1.44 ms, first time under 40 ms) |
| `7cdda96` | Elide redundant `symbols_len` bounds checks in `GET_GLOBAL_FN`, `GetGlobal`, `SetGlobal`, `BindDynamic` (append-only `SymbolTable`) | `arm64.rs` | `ALEXANDRIA-CSV-5K`: **`2.86 ms`** (1.04×), `JSON-PARSE-2K`: **`3.04 ms`** (1.07×), geomean `1.42×` → **`1.47×`** |
| `ce56fc1` | **Step A1 — Flat Inline Immutable Captures:** `JitOp::GetFlatUpval` (2 instr, 1 load, zero `lexical_cells` indirection) via bottom-up/top-down `compute_flat_upvals_tree` | `native.rs`, `arm64.rs`, `lib.rs`, `bytecode.rs` | `PPCRE-LOGS-10K`: **`39.67 ms`** (−0.48 ms) |
| `272932d` | `PARSE-INTEGER` (`1`-arg & `:start`/`:end`) zero-sync `host_call` fast path + recover `flat_upvals` for top-level chunks loaded from `.fasl` | `bytecode.rs`, `fasl.rs` | `JSON-PARSE-2K`: `3.18 ms` → **`2.89 ms`** (**−9.1%**, `1.09×` faster), geomean `1.42×` → **`1.47×`** |
| `89b0ce1` | Remove heap `String` allocation (`to_ascii_uppercase()`) in `MAKE-HASH-TABLE` + zero-sync `host_call` fast path + O(1) fresh vector desc push in `MAKE-ARRAY` | `lib.rs`, `bytecode.rs` | `PPCRE-LOGS-10K`: `39.92 ms` → **`38.84 ms`** (−1.08 ms), `JSON-PARSE-2K`: `2.89 ms` → **`2.69 ms`** (**`1.16×` faster**), geomean **`1.50×`** |
| `035642f` | Exact packed-arity check (`w10 == (argc \| (argc << 16))`, 7 instr / 2 branches → 3–4 instr / 1 branch) + paired `STP`/`LDP` closure context save/restore in `CallIndirect` | `arm64.rs` | `PPCRE-LOGS-10K`: `38.84 ms` → **`38.40 ms`** (−0.44 ms), `JSON-PARSE-2K`: **`2.65 ms`** (`1.17×` faster) |
| `96a8438` | Narrow `host_call` refresh for `SPLIT-SEQUENCE` (conses/floats + vec descs only) and `ALIST-HASH-TABLE` (ht descs only) | `lib.rs`, `ecosystem_intrinsics.rs`, `bytecode.rs` | `ALEXANDRIA-CSV-5K`: `3.21 ms` → **`2.98 ms`** (`1.02×` faster), `PPCRE-LOGS-10K`: **`38.25 ms`**, geomean **`1.51×`** |
| `5f38dc7` | **`TailCallIndirect` (`BR x15`)** for `0x005` closures followed by un-targeted `Return` + skip `Value::UNBOUND` padding on exact fixed-arity closure calls | `arm64.rs` | `PPCRE-LOGS-10K`: `38.25 ms` → **`36.22 ms`** (**−2.03 ms / −5.3%**, single biggest cut in this series!), geomean **`1.53×`** |
| `e6fdada` | Drop redundant `jit_entries_len` bounds check, use indexed `ldr_x_reg_lsl3`, and add `TailCallExtern` (`BR x15`) in `CallExtern`/`CallExternPadded` | `arm64.rs` | `JSON-PARSE-2K`: `2.76 ms` → **`2.67 ms`** (`1.17×` faster), geomean **`1.53×`** |
| `838f4ae` | Enforce `packed_arity != 0 ⇒ entry_addr != 0`, drop redundant `cbz entry_addr` on `argc >= 1` `CallIndirect` hot path, add `Kind 2` (`0x205`) tail call | `bytecode.rs`, `arm64.rs` | `ALEXANDRIA-CSV-5K`: **`2.85 ms`** (`1.07×` faster), `FLEXI-UTF8-5K`: **`0.96 ms`** (`11.92×` faster), geomean **`1.56×`** |
| `2df4d2b` | Drop redundant `jit_entries_len` bounds check, use indexed `ldr_x_reg_lsl3`, and add `TailCallGeneric` (`BR x15`) in `CallGeneric` | `arm64.rs` | `PPCRE-LOGS-10K`: `37.08 ms` → **`36.85 ms`**, `JSON-PARSE-2K`: **`2.68 ms`** (**`1.20×` faster**), geomean **`1.57×`** (highest geomean) |
| `604295c` | Infer entry-guarded fixnum index parameters (`infer_fixnum_index_params` from direct `Schar`/`Aref`/`Subseq`) across both source and `.fasl`-loaded chunks | `native.rs` | `PPCRE-LOGS-10K`: **`36.66 ms`**, `ALEXANDRIA-CSV-5K`: **`2.87 ms`**, `JSON-PARSE-2K`: **`2.64 ms`** (fastest JSON) |
| `dbf6e97` | Guard `0x005` `TailCallIndirect` with `caller_is_closure` (soundness fix; `Kind 2` tail calls stay enabled everywhere) | `arm64.rs` | Fixed `TYPE-ERROR` when a `Kind 2` chunk tail-called a `0x005` closure without outer context save; `PPCRE-LOGS-10K`: `37.06 ms`, geomean `1.54×` |
| `60cfe73` | O(1) `dirty.len() == 1` free-slot reuse fast path in `host_call` `MAKE-ARRAY` (skips `sync_jit_vec_descs`, `vector_meta` lookup, and unchanged `ctx.set_vec_descs`/`set_vec_fps`) | `bytecode.rs` | `PPCRE-LOGS-10K`: `37.06 ms` → **`36.45 ms`** (−0.61 ms), `ALEXANDRIA-CSV-5K`: **`2.80 ms`** (all-time best, `1.08×`), `JSON-PARSE-2K`: **`2.60 ms`** (all-time best, `1.18×`), geomean **`1.55×`** |
| *HEAD* | **16-bucket exact-length (`0..=15`) inline ARM64 `MAKE-ARRAY` pool** (`refill = 8` per bucket; fixes single-length thrashing) | `native.rs`, `arm64.rs`, `lib.rs`, `gc.rs`, `bytecode.rs` | `PPCRE-LOGS-10K`: **`36.31 ms`** (**`2.51×`**, −57.4% from `85.25 ms`!), `FLEXI-UTF8-5K`: **`0.95 ms`** (`11.86×`), `ALEXANDRIA-CSV-5K`: **`2.81 ms`** (`1.09×`), geomean **`1.56×`** |

*(Also on this branch: `81d276a` vectorized `CL:FILL` with `slice::fill`, and `9b5ec44` added standalone safe-Rust `RUCL-REGEX` at **`16.69 ms`** on 10K logs — 2.2× faster than unmodified `cl-ppcre` on RUCL without shadowing `cl-ppcre`.)*

---

## 3. What Did NOT Help (Reverted or Skipped)

| Experiment | Outcome | Why It Didn't Help |
| :--- | :--- | :--- |
| **Single-length `JitVecPoolSlot` inline ARM64 `MAKE-ARRAY` pool** (`refill_count = 32`) | **Reverted** (`PPCRE-LOGS-10K`: `36.66 ms` → **`60.16 ms`**) | `rx-line` (`len = 7`) and `rx-kv` (`len = 2`) alternate on every log line. A single-length pool repeatedly missed, thrashed `last_len`, and over-allocated 32 vectors per refill — exploding GC sweep work. |
| **`general_pool` capacity rounding `next_power_of_two().max(8)`** | **Reverted** (`PPCRE-LOGS-10K`: `36.52 ms` → `37.50 ms`, geomean `1.54×` → `1.48×`) | Slightly worse cache footprint with no measurable win over existing `VectorSlab::general_pool`. |
| **Global pinned `x27 = LEXENV` register ABI** (`9 → 8` callee-saved regs) | **Reverted** (`JSON-PARSE-2K`: `2.70 ms` → `2.97 ms` (+10%), `PPCRE-LOGS-10K`: `36.52 ms` → `37.45 ms`, geomean `1.54×` → `1.51×`) | Stealing `x27` globally forced **non-closure** functions like `json-parse-val` and 9+-local `cl-ppcre` helpers to spill a hot variable to the stack. Apple Silicon's OoO engine already hid the L1 load from `[x28, #192]`. |
| **Dual-issue `vec_descs_len`/`ptr` + `ldp` `desc.len`/`kind`** (`f8a3ad6`) | **Reverted in `5e904b1`** (`PPCRE-LOGS-10K`: `36.66 ms` → `36.82 ms`, geomean `1.56×` → `1.54×`) | Within noise / slight regression on 3 of 4 workloads (`PPCRE`, `ALEXANDRIA`, `JSON`). |
| **Local `x13`/`x12` reuse across back-to-back `GetUpval`/`GetFlatUpval`** (`5a03419`) | **Reverted in `547256a`** (`PPCRE-LOGS-10K`: `36.52 ms` → `37.01 ms`, `JSON`: `2.70 ms` → `2.75 ms`) | Did not beat `604295c`/`5e904b1`; L1 load latency was already hidden on M-series OoO. |
| **`SymbolEntry.jit_entry` in free padding (offset `56..64`)** | **Skipped (not implemented)** | Hot global calls already lower directly to `JitOp::CallExtern` or `JitOp::CallGeneric` at JIT compile time, so it wouldn't fire on `PPCRE-LOGS-10K`. |
| **Earlier `perf/closure-graph-pe` (`753b815`)** | Kept on separate branch (`PPCRE-LOGS-10K`: `205.75 ms`) | Cleared `jit_entries[bc_idx] = 0` on shared closure chunks, forcing indirect callers back to `host_call`. Needs **cloned `bc_idx`** per specialized closure. |
| **Cloned-chunk super-closure fusion (`perf/super-closure-fusion`)** | **Solved root cause & measured** (`PPCRE-LOGS-10K`: `40.88–41.19 ms` vs `37.06 ms`, geomean `1.50×` vs `1.54×`) | Two real latent soundness bugs were found & fixed (`compute_flat_upvals_tree` `OuterUpval` check in `7f85500` and `caller_is_closure` guard on `0x005` tail calls). Once fixed, `PPCRE-LOGS-10K` passed with exact checksum `4345000`, **but** cloning every closure into its own `bc_idx` hurt I-cache locality (`+3.8 ms` vs shared chunks) when only partial `CallExtern` folding was applied. |
| **Single-chunk closure-chain inlining (`try_fuse_flat_closure_chunk`)** | **Reverted** (`PPCRE-LOGS-10K`: `36.31 ms` → `37.27 ms`, `ALEXANDRIA`: `2.81 ms` → `2.93 ms`, `JSON`: `2.70 ms` → `2.76 ms`, geomean `1.56×` → `1.51×`) | Verified exact checksums & `150/150` ANSI tests. Hooked both `host_op::MAKE_CLOSURE` and interpreter `Op::MakeClosure` (where `cl-ppcre:create-scanner` runs cold). Even when splicing small `flat_upvals` callees (`<= 48` ops) directly into one chunk, creating per-closure fused `bc_idx` entries still slightly hurt I-cache / register pressure vs `38a4909`. |
| **Function-level read-only `GetGlobal` hoisting into free `x19..x27` slots** | **Reverted** (`PPCRE-LOGS-10K`: `36.31 ms` → `36.76 ms`, `FLEXI`: `0.95 ms` → `1.00 ms`, `ALEXANDRIA`: `2.81 ms` → `2.87 ms`, `JSON`: `2.70 ms` → `2.74 ms`, geomean `1.56×` → `1.55×`) | Verified `150/150` ANSI tests & exact checksums. Safe zero-spill design using only unused callee-saved regs, but hot `cl-ppcre` scanner closures also contain `CallIndirect` (`next-fn`), so `!has_global_mutator` excluded them. |
| **Skip `cur_closure_idx` save/restore on `caller_is_pure_flat` non-tail `CallIndirect`** | **Reverted** (`PPCRE-LOGS-10K`: `36.31 ms` → `36.42 ms`, `FLEXI`: `0.95 ms` → `0.99 ms`, `ALEXANDRIA`: `2.81 ms` → `2.83 ms`, `JSON`: `2.70 ms`, geomean `1.56×` → `1.54×`) | Verified `150/150` ANSI tests & exact checksums. On M-series OoO, paired `STP`/`LDP` has the same throughput as single `STR`/`LDR`, and hot hops are already tail calls (`BR x15` from `5f38dc7`) that skip save/restore. |
| **Heap-first `emit_indexed_read` (`Schar`/`Aref` checking `tag==4` before `ShortStr`)** | **Reverted** (`PPCRE-LOGS-10K`: `37.22 ms` → `37.26 ms`, `ALEXANDRIA`: `2.83 ms` → `3.03 ms`, `FLEXI`: `0.97 ms`, `JSON`: `2.78 ms`, geomean `1.55×`) | Verified `150/150` ANSI tests & exact checksums. Apple Silicon predicts the `ShortStr` branch perfectly, so flipping it gave zero absolute gain on `PPCRE-LOGS-10K` while slightly hurting short-string CSV access. |
| **Per-BB `GetGlobal` CSE in `arm64.rs`** | **Reverted** (`PPCRE-LOGS-10K`: `37.22 ms` → `37.11 ms`, `FLEXI`: `1.03 ms`, `ALEXANDRIA`: `3.00 ms`, `JSON`: `2.71 ms`, geomean `1.52×`) | Verified `150/150` ANSI tests & exact checksums. Within noise on `PPCRE-LOGS-10K`; M-series OoO already hides the L1 `symbols[sym].value` load. |
| **`JitVecPoolBucket` refill batch `8 → 64`** | **Kept** (`PPCRE-LOGS-10K`: `37.22 ms` → **`36.48 ms`**, `JSON-PARSE-2K`: `2.71 ms` → **`2.65 ms`** (`1.19×` faster), Cold ASDF: `19.4×–49.3×` faster) | 8× fewer `host_call` refills on active exact-length buckets; `make check` 0 warnings, `150/150` ANSI tests. |
| **Paired `STP`/`LDP` in `BindDynamic`/`UnbindDynamic`** | **Kept** (`PPCRE-LOGS-10K`: `36.48 ms` → **`36.27 ms`** (`2.51×` vs SBCL `14.46 ms`), Cold ASDF: `19.0×–48.2×` faster) | Halves save/restore memory ops across `~325K` dynamic special bind/unbind pairs per 10K log lines; `make check` 0 warnings, `150/150` ANSI tests. |

---

## 3b. Opt-In Tier-3 SSA Compiler (`tier3-cranelift`)

- Added optional `--features tier3-cranelift` dependency in `crates/rucl-jit/Cargo.toml` (using locally cached `cranelift-* 0.110.3`; **zero** impact on default builds, compile time, or `19×–49×` faster cold ASDF compile+load).
- Implemented `crates/rucl-jit/src/tier3_cranelift.rs` sharing Tier-2's exact C-ABI entry (`extern "C" fn(*const u64, *mut JitRuntimeCtx) -> u64`, `Value::UNBOUND` deopt sentinel) with `compile_tier3_cranelift_with_min_arity` and `call_with_ctx`.
- Lowered core fixnum/bitwise/char/comparison/branch/loop `JitOp`s plus `GetFlatUpval`, `GetGlobal`, `SetGlobal`, inline `vec_descs_ptr` **`Schar`/`Aref`** (with `jit_host_trampoline` fallback), `CallIndirect`, and `HostCall`.
- Forwarded optional `tier3-cranelift` feature through `crates/rucl-vm/Cargo.toml` and `crates/rucl-cli/Cargo.toml`.
- Verified `cargo test --offline -p rucl-jit --features tier3-cranelift tier3_cranelift`: **4/4 passed, 0 warnings** (`tier3_cranelift_matches_tier2_sum_loop`, `tier3_cranelift_flat_upval_and_global_with_ctx`, `tier3_cranelift_schar_and_call_indirect_via_host`, `tier3_cranelift_inline_vec_desc_schar_and_aref`).
- **Status:** **Reverted** (`8d71006`..`fa74fba`) to keep the branch strictly at peak `38a4909` with zero extra `Cargo.lock` bloat, since `tier3-cranelift` did not improve performance over Tier-2 ARM64.
- **Release head-to-head benchmark (`tier3_cranelift_bench_vs_tier2_schar_scan`, 20K scans of a 94-byte log line):**
  - `tier2_arm64`: **`2.83 ms`**
  - `tier3_cranelift` (`opt_level = "speed"`): **`2.83 ms`** (**`1.00×`**)
  - **Key takeaway:** Our hand-rolled Tier-2 ARM64 JIT already matches Cranelift `opt_level = "speed"` on tight `schar` loops while staying Cranelift-free and `19×–49×` faster on cold ASDF loads. The remaining `2.51×` gap on `PPCRE-LOGS-10K` (`36.31 ms` vs SBCL `14.46 ms`) is inter-procedural (`cl-ppcre` closure chain + specials + vector/register bookkeeping), not intra-loop codegen quality.

---

## 3c. Standalone Safe-Rust `RUCL-REGEX` Optimization (Zero `cl-ppcre` Shadowing)

- **Baseline (compiled `defun`, 10K HTTP logs, exact checksum `4345000`):** `17.11 ms` (`16.83–17.29 ms`) vs unmodified Quicklisp `cl-ppcre` `36.31 ms` on RUCL and `14.12 ms` on SBCL 2.6.9.
- **Profile split (`SCAN-ONLY` without `subseq`/`parse-integer`):** **`16.02–16.38 ms`** (**95.3%** of total runtime is inside `RUCL-REGEX:SCAN` itself: `HashMap` cache lookup + 2 fresh `reg_starts`/`reg_ends` vector allocations per call + recursive AST `match_seq`).
- **Kept improvements (100% general, safe Rust, `150/150` ANSI tests, 0 warnings):**
  1. NEON-vectorized **`memchr::memchr`** literal-byte jump for `disjoint_prefix` regexes whose `next_m` matches a single byte (`<atom>+ <literal>`).
  2. Narrowed **`vec_descs`-only post-call refresh** for `RUCL-REGEX:SCAN` (`rucl_regex_scan_builtin_idx` in `bytecode.rs`).
  3. **Flat `AsciiOp` bytecode VM** (`compile_ascii_prog` / `exec_ascii_prog`) replacing recursive AST `match_seq` for ASCII regexes (`Byte`, `Mask`, `RepeatMaskDisjoint`, `RepeatMaskGreedy`, `StartAnchor`, `EndAnchor`, `CaptureStart`/`CaptureEnd`, `Split`/`Jump`).
  4. **Inline stack `[BtFrame; 16]` backtracking + 2-slot `REGEX_MRU` cache** (`8b1f685`, eliminating per-match heap `bt` allocations and `HashMap` hashing on alternating patterns).
  5. **Range-fusion transform** (`096a91f`): `(parse-integer (subseq s a [b]))` → `(parse-integer s :start a [:end b])` in `bytecode.rs`. Pushed unmodified `PPCRE-LOGS-10K` to **`35.82 ms`** (`2.52×`, first time under 36 ms, `1.56×` geomean).
  6. **Native ARM64 Regex JIT (`11634ed`, `crates/rucl-jit/src/regex_arm64.rs`) + `node_ascii_mask` negated-class fix + zero-sync `RUCL-REGEX:MATCH-P`:** Compiles deterministic ASCII regexes (`Byte`, `Mask`, `RepeatMaskDisjoint`, `StartAnchor`, `EndAnchor`, `CaptureStart`/`CaptureEnd`, prefix-disjoint 2-branch literal `Alt`) directly into executable ARM64 machine code with zero `unsafe` in `rucl-vm`.
- **Result:** `17.11 ms` → `16.60–16.81 ms` (`0b16436`) → `14.02–14.03 ms` (`28ca927`) → `13.00–13.41 ms` (`8b1f685`) → `6.29–6.68 ms` (`11634ed`) → **`4.03–4.22 ms`** (with `rest: &[&[RegexNode]]` fix unlocking **100% native ARM64 JIT** for `rx-line` — **−76.4% vs baseline, `3.36×–3.52×` faster than SBCL 2.6.9 `cl-ppcre` `14.20 ms`!, `8.9×` faster than unmodified `cl-ppcre` on RUCL**, exact checksum `4345000`).
- **Parallel batch matcher (`RUCL-REGEX:COUNT-MATCHES-PAR`, zero-copy newline-partitioned `&[u8]` slices across `std::thread::scope`, 1M HTTP logs / 86.3 MB):**
  - `1` thread: **`75.13 ms`** (`1.15 GB/s`, `13.3M lines/s`)
  - `2` threads: **`37.85 ms`** (**`1.98×`** scaling, `2.28 GB/s`)
  - `4` threads: **`19.21 ms`** (**`3.91×`** scaling, `4.49 GB/s`)
  - `8` threads: **`9.74 ms`** (**`7.71×`** scaling, **`8.86 GB/s`**, **`102.7M lines/s`**)
- **Zero-alloc SIMD `CL:SEARCH` fast path (`crates/rucl-vm/src/ansi_symbols.rs`):** Isolated component profiling of `cl-ppcre:create-scanner "hello"` discovered `*use-bmh-matchers* = NIL` in BOTH RUCL and SBCL, so `create-bmh-matcher` falls back to `(search pattern *string* :start2 start-pos :end2 *end-pos* :test #'char=)`. Previously `CL:SEARCH` heap-allocated `String`s for every keyword, converted both strings to `Vec<Value>`, cloned both `Vec<Value>` again, and called `apply_function(#'char=)` per character pair! Adding a zero-alloc `memchr::memmem::{find, rfind}` / `memchr::{memchr, memrchr, memchr2, memrchr2}` fast path for non-displaced ASCII strings with `is_keyword` + builtin test verification (`CHAR=`/`EQL`/`EQ`/`EQUAL`/`CHAR-EQUAL`/`EQUALP`):
  - `ppcre-bmh hit` (10K `"hello"`): `2.75 ms` → **`0.90 ms`** (**`3.06×` faster**; SBCL `0.62 ms`)
  - `ppcre-bmh miss` (10K `"world"`): `2.26 ms` → **`0.92 ms`** (**`2.46×` faster**; SBCL `0.34 ms`)
  - `ppcre-bmh long` (10K 86-char HTTP log): `14.09 ms` → **`1.00 ms`** (**`14.1×` faster**; **`7.22×` FASTER than SBCL `7.22 ms`!**)
  - `ppcre-rx long` (10K 86-char HTTP log): `14.58 ms` → **`1.35 ms`** (**`10.8×` faster**; **`5.53×` FASTER than SBCL `7.46 ms`!**)
  - `PPCRE-LOGS-10K`: `36.27 ms` → **`35.93 ms`** (**`2.49×`**, first time under `2.50×` on `bench_realworld_libs_vs_sbcl.py`!)
  - `FLEXI-UTF8-5K`: `1.08 ms` → **`0.98 ms`** (**`11.69×` faster**), `ALEXANDRIA-CSV-5K`: **`2.89 ms`** (`1.06×` faster), `JSON-PARSE-2K`: **`2.71 ms`** (`1.17×` faster), geomean **`1.55×`**.
- **Inline `JitOp::Functionp` + `Op::TypepConst` lowering (`crates/rucl-jit/src/native.rs`, `arm64.rs`, `x86_64.rs`, `crates/rucl-vm/src/bytecode.rs`):** `RUCL_PROFILE_HOST_CALLS=1` revealed `cl-ppcre:do-scans` / `do-register-groups` calling `(typep regex 'function)` via `host_op::TYPEP_CONST` (`RefreshKind::Full`) **60,204 times (`2.301 ms`, `38 ns/call`)**. Added `JitOp::Functionp` (2-instruction `TAG_FUNCTION == 5` check with `peek_fused_bool_branch`) and lowered `Op::TypepConst` for `FUNCTION`, `SYMBOL`, `CONS`, `LIST`, `ATOM`, `NULL` directly to inline JIT ops:
  - `TYPEP_CONST` host calls: `60,204` (`2.301 ms`) → **`201` (`0.034 ms`, −99.7%!)**
  - `rx-kv do-reg-groups 10k`: `16.36 ms` → **`15.18 ms`** (**`−1.18 ms`**)
  - `full ppcre-logs 10k` (standalone): `35.69 ms` → **`33.27 ms`** (**`−2.42 ms`**)
  - `PPCRE-LOGS-10K` (`bench_realworld_libs_vs_sbcl.py`, median of 3): `35.93 ms` → **`35.37 ms`** (**`2.44×` slower — new all-time best!**)
  - `FLEXI-UTF8-5K`: **`0.97 ms`** (`11.62×` faster), `ALEXANDRIA-CSV-5K`: **`2.84 ms`** (`1.07×` faster), `JSON-PARSE-2K`: **`2.79 ms`** (`1.13×` faster), geomean **`1.55×`**.
- **Inline `ShortStr` `emit_subseq` inside `CallIndirect` (`argc == 3`) (`crates/rucl-jit/src/arm64.rs`):** `RUCL_PROFILE_HOST_CALLS=1` revealed `CallIndirect` `argc == 3` (`builtins.subseq_id`) bypassed `emit_subseq`'s inline `<= 6`-byte `ShortStr` packing and routed unconditionally to `host_op::SUBSEQ` (**240,000 calls, `8.236 ms`**). Adding a `dst_slot` parameter to `emit_subseq` and calling it directly at the `CallIndirect` `argc == 3` fast path:
  - `SUBSEQ` host calls: `240,000` (`8.236 ms`) → **`30,000` (`1.071 ms`, −87.5%!)**
  - `FALLBACK_STR_EQ2` host calls: `30,000` (`0.672 ms`) → **`0` (−100%!)** (`status` `"200"` is now an inline `ShortStr`)
  - `full ppcre-logs 10k` (standalone): `33.27 ms` → **`29.57 ms`** (**first time under `30 ms`!**)
  - `PPCRE-LOGS-10K` (`bench_realworld_libs_vs_sbcl.py`, median of 3): `35.37 ms` → **`32.95 ms`** (**`2.28×` slower vs SBCL `14.43 ms` — new all-time best, −3.32 ms in this session!**)
  - `FLEXI-UTF8-5K`: **`0.96 ms`** (`11.81×` faster), `JSON-PARSE-2K`: **`2.66 ms`** (`1.17×` faster), standalone `ALEXANDRIA-CSV-5K`: **`2.77–2.83 ms`** (no regression), geomean **`1.51×`**.
- **Paired `ldp_w` in `emit_load_vec_desc` + vector-first `AREF`/`SVREF` (`crates/rucl-jit/src/arm64.rs`):** Replaced two 32-bit loads (`desc.len`, `desc.kind`) with `enc::ldp_w_base(11, 12, 14, 8)` in `emit_load_vec_desc`, and skipped the `ShortStr` pre-check on `emit_indexed_read` when `allow_general_and_u8 == true` (`AREF`/`SVREF`), keeping `SCHAR`/`CHAR` `ShortStr`-first:
  - `REGISTER-shape hit 200k`: `1.86 ms` → **`1.67 ms`** (`1.18×` vs SBCL `1.41 ms`); `fail 200k`: `2.33 → 2.23 ms`; `svref+set 200k`: `1.68 → 1.60 ms`
  - `rx-kv CAP 10k`: `9.03 ms` → **`8.22 ms`** (`−0.81 ms`)
  - `rx-line scan 10k`: `13.41 ms` → **`12.01 ms`** (`−1.40 ms`)
  - `full ppcre-logs 10k` (standalone): `29.57 ms` → **`28.85 ms`** (**first time under `29 ms`!**)
  - `PPCRE-LOGS-10K` (`bench_realworld_libs_vs_sbcl.py`, median of 3): `32.95 ms` → **`32.34 ms`** (**`2.24×` vs SBCL `14.43 ms` — new all-time best!**)
  - `JSON-PARSE-2K`: **`2.62 ms`** (**`1.23×` faster than SBCL — new all-time best!**), `FLEXI-UTF8-5K`: **`0.97 ms`** (`11.66×` faster).
- **Relaxed `sync_new_jit_vec` O(1) push guard (`crates/rucl-vm/src/bytecode.rs`):** Switched `self.heap.vector_meta.is_empty()` to `dirty.is_empty() && !self.heap.vector_meta.contains_key(&idx)` so newly allocated `StringSlice`s from `> 6`-byte `SUBSEQ` take the O(1) push path even when unrelated vectors have fill-pointers:
  - `PPCRE-LOGS-10K` (`bench_realworld_libs_vs_sbcl.py`, median of 3): `32.34 ms` → **`31.88 ms`** (**`2.21×` vs SBCL `14.40 ms` — new all-time best, −4.39 ms this session!**)
  - `JSON-PARSE-2K`: **`2.59 ms`** (**first time under `2.60 ms`**), `FLEXI-UTF8-5K`: **`0.98 ms`** (`11.43×` faster), geomean **`1.50×`**.
  - Note: remaining `30,000` `> 6`-byte `SUBSEQ` calls still total `1.071 ms` (`36 ns/call`, dominated by the `host_call` boundary + `Arc::clone`).
- **Fixed `Tag::Function` sentinel (`0x8000_0005`) bug in `pick_gf_targets` (`crates/rucl-vm/src/bytecode.rs`):** For single-method GFs specialized on `FUNCTION`, the subclass-expansion loop pushed a second target so `count == 2` and skipped the `count == 1` check that maps `FUNCTION` to `0x8000_0005`, causing 100% of calls to fall back to `host_op::CALL_GLOBAL` (`136 ns/call`):
  - `gf1 32.5k`: `4.70 ms` (`32,700` `CALL_GLOBAL` host calls) → **`0.09 ms`** (**`0` host calls, `52.2×` faster!**)
  - `gf-plain 32.5k`: `5.17 ms` → **`0.08 ms`** (**`64.6×` faster, `2.5×` faster than SBCL `0.20 ms`!**)
  - Next blocker exposed: `gf-key+dyn 32.5k` (`4.04 ms` vs `fn-key+dyn` `0.38 ms`) — `jit_min_max_arity` rejects `&key` methods via `(!abi.needs_prep)`.
- **Static-`&key` single-dispatch fast path for `FUNCTION`-specialized CLOS methods + `Op::UnbindDynamic` epilogue fix (`crates/rucl-vm/src/bytecode.rs`):**
  1. Added a `JitOp::Functionp`-guarded static-`&key` lowering in `lower_chunk_to_jit_ops` (reusing `try_resolve_static_key_slots` + `CallExtern` + `gf_epoch` invalidation + `host_op::CALL_GLOBAL` fallback on miss) so calls to `cl-ppcre:scan` and `defmethod ((f function) ... &key ...)` bypass CLOS dispatch & keyword parsing.
  2. Fixed a latent dynamic-binding leak in `compile_fn_chunk` (`bytecode.rs:3237`): functions with special lambda parameters (e.g., `cl-ppcre:scan`'s `((:real-start-pos *real-start-pos*) nil)`) emitted `Op::BindDynamic` without a matching `Op::UnbindDynamic(fn_scope.dyn_depth)` before `Op::Return` (relying on the Rust `dyn_mark` loop). Under direct JIT `CallExtern`, that leaked 1 `JitDynSave` per call (causing `169,877` `BIND_DYNAMIC` host calls / `3.53 ms` and `SIGSEGV` on `t_f4_20k`). Emitting `Op::UnbindDynamic(fn_scope.dyn_depth)` before `Op::Return` eliminated both the leak and the crash:
  - `gf-key+dyn 32.5k`: `4.04 ms` → **`0.40 ms`** (**`10.1×` faster, `3.25×` faster than SBCL `1.30 ms`!**)
  - `kv do-scans 10k`: `14.25 ms` → **`9.90 ms`** (**`−4.35 ms`**, `scan` wrapper down to **`+0.39 ms`**!)
  - `kv do-reg-groups parse 10k`: `14.75 ms` → **`10.24 ms`** (**`−4.51 ms`**!)
  - `rx-line scan 10k`: `13.55 ms` → **`10.98 ms`** (**`−2.57 ms`**, `scan` wrapper down to **`+0.22 ms`**!)
  - `rx-kv scan 10k`: `10.32 ms` → **`7.98 ms`** (**faster than direct `funcall`!**)
  - `t_f4_20k`: `30.55 ms` (`b76b862`) / `EXIT=139` → **`19.67–20.03 ms`** (`EXIT=0`, **`1.53×` faster!**)
  - `full ppcre-logs 10k` (standalone): `35.69 ms` → **`22.31 ms`** (**`−13.38 ms`, `1.47×` vs SBCL `15.15 ms`!**)
  - **`PPCRE-LOGS-10K` (`bench_realworld_libs_vs_sbcl.py`, median of 3): `31.88 ms` (`2.21×`) → `26.07 ms` (`1.80×` vs SBCL `14.48 ms` — `−10.20 ms` this session!!)**
  - `FLEXI-UTF8-5K`: **`0.96 ms`** (`11.77×` faster), `JSON-PARSE-2K`: **`2.60 ms`** (`1.20×` faster), geomean **`1.60×` vs SBCL**!
- **Reverted — `and_imm_0xfff` 1-instruction mask in `CallIndirect`:** Replaced `movz x10, #0xfff; and x10, fn_reg, x10` with `enc::and_imm_0xfff(10, fn_reg)`. Result: `PPCRE-LOGS-10K` `26.07 → 26.86 ms`, standalone `22.31 → 22.62 ms`, `kv: \w+=` `5.20 → 5.21 ms`, `ln: ip-user-ts` `6.20 → 6.25 ms` (absorbed by M-series OoO core). Reverted cleanly.
- **Confirmed post-`288741d` steady-state profile (`RUCL_PROFILE_HOST_CALLS=1` standalone `PPCRE-LOGS-10K`):** ZERO `TYPEP_CONST`, ZERO `FALLBACK_STR_EQ2`, ZERO `BIND_DYNAMIC`, ZERO `CALL_GLOBAL`, and ZERO `CALL_INDIRECT` host calls in the hot loop; the only remaining `host_call` is `SUBSEQ` on `path` (`20,000` calls across 2 runs = `1.169 ms`, `0.58 ms`/run). Remaining sub-regex gap vs SBCL 2.6.9 is concentrated in `kv: \w+=` (`5.20 ms` vs `3.05 ms`) and `ln: ip-user-ts` (`6.20 ms` vs `3.55 ms`) non-tail closure hops.
- **Reverted — Cloned-chunk flat-closure specialization (`try_specialize_flat_closure` + `Op::CallIndirect` → `CallExtern`):**
  1. First pass (without `jit_entries[spec_bc] != 0` guard): `ln: ip-user-ts` `6.25 → 27.51 ms`, `PPCRE-LOGS-10K` `26.07 → 61.74 ms` (un-JITtable clones pushed closures to VM).
  2. With `jit_entries[spec_bc] != 0` guard + `Op::CallIndirect` `const_states` (only hooked in `host_op::MAKE_CLOSURE`): `PPCRE-LOGS-10K` `25.62 ms` (`1.75×`, standalone `22.03 ms`).
  3. Also hooked in `exec_bytecode_fast_loop` `Op::MakeClosure` (even with `is_tail_extern` enabled by skipping `TrimLocals` before `Return`): `kv: =[0-9]+` improved `1.39 → 1.05 ms`, `FLEXI` `0.93 ms` (`12.10×`), `JSON` `2.52 ms` (`1.25×`), **but** `ln: ip` regressed `1.39 → 2.10 ms`, `ln: full cap` `11.31 → 14.22 ms`, `PPCRE-LOGS-10K` `26.07 → 29.57 ms` (`2.03×`, `CALL_BUILTIN` jumped to `32,855` calls / `2.28 ms`). Reverted cleanly back to `26.07 ms` (`1.80×`).
  - **Lesson:** `CallExtern` without full callee-body inlining doesn't beat RUCL's tuned single-cache-line `JitClosureDesc` `CallIndirect`, and specializing at `Op::MakeClosure` breaks `cl-ppcre`'s hot-cache locality / introduces `CALL_BUILTIN` overhead when closures are reconstructed. Any future attempt should keep `main`'s `26.07 ms` baseline intact and only inline small leaf closure bodies (`<= 12` ops) directly into the caller.
- **Zero-copy `StringSlice` in `alloc_substr` (`605a063`, `crates/rucl-core/src/arena.rs`):** For `7..=128`-byte slices of `>= 24`-byte heap strings (or existing `StringSlice`s) when `RUCL:*COW-SLICES*` is enabled, `alloc_substr` previously copied into `tmp[128]`, re-validated UTF-8, and called `alloc_pooled_str`. Wiring `StringSlice` CoW directly into `alloc_substr`:
  - `split-only`: `1.79 ms` → **`1.52 ms`** (**`−15.1%`**)
  - `ht-only`: `0.89 ms` → **`0.85 ms`**
  - `ALEXANDRIA-CSV-5K` standalone steady state (12-run probe): `2.81–2.96 ms` → **`2.47–2.61 ms`** (**`−0.30 ms`, `~1.20×` faster than SBCL `3.02 ms`!**)
  - `ALEXANDRIA-CSV-5K` inside `bench_realworld_libs_vs_sbcl.py`: `3.67 ms` → **`3.39 ms`** (`−0.28 ms`; remaining `~0.8 ms` is the power-of-2 `Vec::grow` spike).
  - Geomean: **`1.60×` vs SBCL** (`FLEXI` `0.96 ms` / `11.72×`, `JSON` `2.67 ms` / `1.15×`, `PPCRE` `26.71 ms` / `1.85×`).
- **Safe-point vector major GC threshold (`crates/rucl-vm/src/lib.rs`, `gc.rs`):** Added `next_vector_gc_threshold` (`40,000`, doubling against `VectorSlab::live_len()`) checked at `eval_toplevel` and `eval_dolist` (with `cell`, `next`, `tagbody_tail` rooted in `tier0_root_cells`/`tier0_root_vals`), recycling dead `StringSlice`s via `VectorSlab::free` instead of triggering `libmalloc` `vm_allocate` zero-fill page faults:
  - **`ALEXANDRIA-CSV-5K`:** `3.67 ms` (`1.20×` slower) → **`2.48 ms`** (**`1.23×` FASTER than SBCL `3.05 ms` — all-time record, `−1.19 ms`!**)
  - **`JSON-PARSE-2K`:** `2.67 ms` (`1.15×` faster) → **`2.28 ms`** (**`1.39×` FASTER than SBCL `3.17 ms` — all-time record, `−0.39 ms`!**)
  - **`FLEXI-UTF8-5K`:** **`0.94 ms`** (**`12.06×` FASTER than SBCL `11.35 ms`!**)
  - **`PPCRE-LOGS-10K`:** `27.11 ms` (`1.87×` vs SBCL `14.53 ms`, checksum `4345000`)
  - **Real-world geomean:** `1.60×` → **`1.82×` vs SBCL (ALL-TIME RECORD!)**
  - **Cold ASDF:** `split-sequence` **`7.6 ms` (`49.04×`)**, `alexandria` **`9.6 ms` (`47.96×`)**, `trivial-gray-streams` **`7.2 ms` (`19.57×`)**, `flexi-streams` **`42.2 ms` (`44.24×`)**, `cl-ppcre` **`22.1 ms` (`43.14×`)**.
- **In-place `jit_closure_flat_data` minor-GC relocation (`56c9811`, `gc.rs`) + O(1) `JitClosureDesc` append (`bytecode.rs`):**
  - Replaced `jit_closure_flat_data.clear()` with in-place `forwarded_old_index` relocation during minor GC (`6aa625b` → `56c9811`).
  - Removed unconditional `self.jit_closure_descs_dirty = true` on `host_op::MAKE_CLOSURE` append and made `sync_closure_descs` append from `descs.len()..n` instead of clearing & rebuilding all `N` descriptors.
  - `create-scanner` (both regexes, warmed 100×): `6.090 ms` → **`3.464 ms`** (**`1.76×` faster!**)
  - `ALEXANDRIA-CSV-5K`: **`2.48 ms`** (**`1.25×` faster than SBCL `3.10 ms`**), `FLEXI-UTF8-5K`: **`0.95 ms`** (`11.99×`), `JSON-PARSE-2K`: **`2.35 ms`** (`1.34×`), `PPCRE-LOGS-10K`: `27.55 ms` (`1.88×`), geomean **`1.81×` vs SBCL**.
- **Reverted — Same-cache-line 1-char fast-fail guard in `JitClosureDesc::pad` (`arm64.rs` + `bytecode.rs`):** Detected 1-arg flat closures matching `(and (< start-pos *end-pos*) (char= (schar *string* start-pos) chr) ...)` (all 9 `char-matcher` closures in `cl-ppcre` matched once `fail1 != fail2` was relaxed) and packed `(1 << 56) | (chr << 48) | (end_sym << 24) | str_sym` into `JitClosureDesc::pad` (offset 24). Result: `kv: \w+=[0-9]+` dropped **`4.87 → 4.23 ms` (`−0.64 ms`, `1.07×` vs SBCL `3.95 ms`!)** and `kv: \w+=` dropped `5.39 → 5.30 ms`, **but** running `ldr x14, [x11, #24]; cbz` + `x11` preservation on every unguarded `CallIndirect(1)` hurt `kv: (\w+)=([0-9]+)` (`8.00 → 8.52 ms`), `ln: ip-user-ts` (`6.42 → 6.65 ms`), and `PPCRE-LOGS-10K` (`26.48 → 27.66 ms`, geomean `1.79×`). Reverted cleanly back to `c65a97e` (`1.81×` geomean).
  - **Lesson:** Guarding inside the shared `CallIndirect(1)` dispatch pays overhead on every unguarded closure call (`REGISTER`, `store-end-of-reg`, `word-char-p`). A net win requires emitting the fast-fail **only** at call sites known to target `char-matcher` (not on every `CallIndirect(1)`).
- **Eliminated remaining O(N²) `JitClosureDesc` dirty rebuilds (`937c2da`, `bytecode.rs`):** Removed 3 spurious `jit_closure_descs_dirty = true` lines (in `host_op::MAKE_CLOSURE` after in-place `upvals_ptr` rewrite, and in `sync_closure_descs` for `jit_closure_upval_meta` / `jit_closure_flat_offs` appends, keeping the `dirty = true` only when `jit_closure_flat_data` actually reallocates).
  - `create-scanner x100` (5 consecutive runs): `239.6 → 529.1 ms` (O(N²) blowup!) → **`199.7 → 236.7 ms` (flat O(1)!)**.
- **ANSI-exact cross-tag fast-NIL in `EQUALP` (`1d646e4`, `arm64.rs`):** In `cl-ppcre:create-scanner`'s `:test #'equalp` AST substitution (`scanner.lisp:309`), `Cons` vs `Symbol`/`Fixnum`/etc. previously fell out of the inline `EQUALP` fast path to `host_call`. Rejecting mismatched tags when either side is `Cons (1)`, `Symbol (2)`, or `Function (5)` (never `equalp` to any other tag in ANSI CL):
  - `EQUALP` `CALL_INDIRECT` misses: **`305,054 → 153,260` (−49.8%!)**
  - `CALL_INDIRECT` profiled time: **`158.562 → 83.131 ms` (−47.6%!)**
  - `create-scanner x100` (5 runs): `199.7–236.7 ms` → **`165.5–188.9 ms` (`1.655 ms/pair` run 0; `1.45×–2.87×` faster overall vs start of turn!)**
  - **`PPCRE-LOGS-10K`:** `26.77 ms` (`1.85×`) → **`26.16 ms`** (**`1.81×` vs SBCL `14.47 ms`**)
  - **`JSON-PARSE-2K`:** **`2.22 ms`** (**`1.44×` faster than SBCL `3.19 ms` — all-time record ratio!**)
  - **`ALEXANDRIA-CSV-5K`:** **`2.49 ms`** (**`1.23×` faster**), **`FLEXI-UTF8-5K`:** **`0.95 ms`** (**`12.03×` faster**)
  - **Real-world geomean:** **`1.85×` vs SBCL (NEW ALL-TIME RECORD!)**
- **`EQUALP` `Cons`-vs-`Cons` `car` fast-NIL (`dd07d84`, `arm64.rs`):** When both operands are `Cons (1)`, load `lhs.car`/`rhs.car` (nursery or old-gen) and return `NIL` if they are different Fixnums/Symbols or mismatched `Cons`/`Symbol`/`Function` tags.
  - `EQUALP` `CALL_INDIRECT` misses: **`305,054 → 153,260 → 1,470` (−99.52% total!)**
  - `CALL_INDIRECT` profiled time: **`158.562 → 83.131 → 4.978 ms` (−96.86% / 31.9× faster!)**
  - `create-scanner x100` (5 runs): `165.5–188.9 ms` → **`131.1–135.6 ms`** (`1.31 ms/pair`).
- **Inline `JitOp::Characterp` & `JitOp::Stringp` (`native.rs`, `arm64.rs`, `x86_64.rs`, `bytecode.rs`):** Lowered 1-arg `CHARACTERP`/`STRINGP` (`16,672` `CALL_BUILTIN` misses in `create-scanner`) and `Op::TypepConst` for `"CHARACTER"`/`"STRING"` directly to inline tag checks (`(val & 0xFF) == 0x03`, `(val & 0xFF) == 0x23 || (val & 0xFFFF) == 0x0104`).
  - `create-scanner x100` (5 runs): `131.1–135.6 ms` → **`126.6–132.4 ms`** (**`1.266 ms/pair` run 0**; **`1.89×` faster run 0 / `4.02×` faster run 4** vs `239.6–529.1 ms` at start of turn!)
  - Cold ASDF `cl-ppcre`: **`18.7 ms`** vs SBCL `900.2 ms` (**`48.25×` faster — all-time record!**)
  - `PPCRE-LOGS-10K`: **`26.25 ms`** (`1.84×`), `FLEXI-UTF8-5K`: **`0.94 ms`** (`12.22×`), `ALEXANDRIA-CSV-5K`: **`2.58 ms`** (`1.18×`), `JSON-PARSE-2K`: **`2.20 ms`** (`1.42×`), geomean **`1.83×` vs SBCL**.
- **Zero-sync `SLOT-VALUE` + skip `RefreshKind::Full` for `FIND-CLASS` & 2-arg `MEMBER` (`lib.rs`, `sbcl.rs`, `bytecode.rs`):** Cached `slot_value_builtin_idx`, `find_class_builtin_idx`, and `member_builtin_idx`. Added a zero-sync fast path for 2-arg `SLOT-VALUE` on bound standard instance slots (clearing `ctx.mv_active = 0`) and excluded `FIND-CLASS` and 2-arg `MEMBER` from `RefreshKind::Full` (`~59,814` `CALL_BUILTIN` calls in `create-scanner x100`).
  - `create-scanner x100` (5 runs): `126.6–132.4 ms` → **`123.8–132.7 ms`** (**`1.238 ms/pair` run 0**, **`1.94×` faster run 0 / `3.99×` faster run 4** vs `239.6–529.1 ms` at start!)
  - **`PPCRE-LOGS-10K`:** **`25.95 ms`** (**first time under `26 ms`!** `1.81×` vs SBCL `14.35 ms`)
  - `FLEXI-UTF8-5K`: **`0.94 ms`** (`12.11×`), `ALEXANDRIA-CSV-5K`: **`2.53 ms`** (`1.23×`), `JSON-PARSE-2K`: **`2.24 ms`** (`1.39×`), **geomean `1.84×` vs SBCL**.
- **Zero-alloc stack `[Value; 16]` `APPLY` (`230925c`, `lib.rs`):** Replaced the two heap `Vec<Value>` allocations (`call_args` + `tail_items`) in `def_builtin("APPLY")` with a stack `[Value; 16]` buffer (eliminating `~76,862` heap allocations per `create-scanner x100`).
  - `create-scanner x100` (5 runs): `123.8–132.7 ms` → **`125.9–131.1 ms`** (avg `128.4 ms`, `run 4` `132.7 → 129.4 ms`).
  - Cold ASDF `cl-ppcre`: **`18.6 ms`** (**`48.65×` faster — all-time record!**), `ALEXANDRIA-CSV-5K`: **`2.47 ms`** (**`1.23×` faster — all-time record!**), `FLEXI-UTF8-5K`: **`0.94 ms`** (`12.21×`), `JSON-PARSE-2K`: **`2.25 ms`** (`1.41×`), `PPCRE-LOGS-10K`: `26.50 ms` (`1.82×`), **geomean `1.85×` vs SBCL (tied all-time record)**.
- **Verified `EQUALP` & `SUBSEQ` profiles (no further low-hanging patches):**
  - `EQUALP`: down from **`305,054 → 1,470` misses (−99.52%)** in `create-scanner x100` (~14/pair, mostly true-positive `'(char-class-test)` matches) and already skips `RefreshKind::Full`.
  - `SUBSEQ`: **`20,000` calls across 2 `PPCRE-LOGS-10K` runs = `1.002 ms` (`50 ns/call`, `0.50 ms`/run)**, already using O(1) `sync_new_jit_vec` + zero-copy `StringSlice` CoW.
  - `bc#52 GET-TOKEN`: `0.134 ms` (`0.67%`) in `PPCRE-LOGS-10K` and `3.76 ms` (`0.48%`) in `create-scanner x100` profiled time; skipped after diagnostic cleanup.
- **Fixed silent `infer_fixnum_index_params` deopt bug (`native.rs`):** Pinpointed why `bc#52 GET-TOKEN` (valid native entry `0x1014fc01c`, `host_status=0`) deopted on **100% of calls (`6,774/6,774`)** via `preheader_fixnum_guards[0]` (`mv_active=102`): `infer_fixnum_index_params` falsely marked non-fixnum parameters (like `lexer`, an `Instance`) as fixnums at `pc = 0`. Excluding any parameter used with non-fixnum ops (`InstanceSlotGet`, `InstanceSlotSet`, `InstanceOfP`, `Car`, `Cdr`, `Cadr`, `Caddr`, `Length`, `FillPointer`, `CharCode`, `CharCase`, `CharPred`, `Consp`, `Atom`, `Listp`, `Symbolp`, `Functionp`, `Characterp`, `Stringp`, `Nreverse`):
  - **`CALL_BC` deopts:** `6,774 →` **`0`** in `create-scanner x100` (**100% eliminated!**) and `182 →` **`0`** in `PPCRE-LOGS-10K`!
  - `create-scanner x100` native ratio: `89.7% →` **`93.5%` native** (`316,686 → 264,879` host calls).
  - `create-scanner x100` (5 runs): **`122.2–129.6 ms`** (**`1.222 ms/pair` run 0 — `1.96×` faster run 0 / `4.18×` faster run 4** vs `239.6–529.1 ms` at start of session!).
  - **`ALEXANDRIA-CSV-5K`:** **`2.43 ms`** (**`1.25×` faster than SBCL `3.02 ms` — new all-time record!**)
  - Cold ASDF `cl-ppcre`: **`18.7 ms`** (`48.56×` faster), `PPCRE-LOGS-10K`: `26.34 ms` (`1.85×`), `FLEXI-UTF8-5K`: `0.96 ms` (`11.77×`), `JSON-PARSE-2K`: `2.31 ms` (`1.37×`), geomean `1.82×` vs SBCL.
- **Profiler `jit_deopts` / `typep_misses` + CLOS `TYPEP_CONST` → `JitOp::InstanceOfP` (`lib.rs`, `bytecode.rs`):** Added zero-overhead `jit_deopts` and `typep_misses` tracking to `HostCallProfile` (enabled only under `RUCL_PROFILE_HOST_CALLS=1`). Lowered non-CL CLOS class symbols in `Op::TypepConst` (`SEQ`, `ALTERNATION`, `STR`, `FILTER`, `ANCHOR`, `EVERYTHING` — `5,590` calls) directly to `JitOp::InstanceOfP(cid)` (CPL-checked fallback at `19 ns/call` vs `181 ns/call`, **9.5× faster**!).
  - Verified **`0` silent deopts** across `113,454` native JIT entries in `create-scanner x100`.
  - `TYPEP_CONST` misses: `20,122 → 14,532` (all 6 CLOS classes gone!).
  - `create-scanner x100` (5 runs): **`121.9–128.3 ms`** (avg **`124.5 ms`**, **`1.219 ms/pair` run 0 — all-time record!**).
  - Cold ASDF `cl-ppcre`: **`18.5 ms`** (`48.44×` faster — all-time low in ms!), `PPCRE-LOGS-10K`: **`26.22 ms`**, `FLEXI-UTF8-5K`: **`0.94 ms`** (`12.16×`), `ALEXANDRIA-CSV-5K`: **`2.44 ms`** (`1.24×`), `JSON-PARSE-2K`: **`2.23 ms`** (`1.42×`), **geomean `1.84×` vs SBCL**.
- **Compound CLOS `(OR ...)` `TYPEP_CONST` → chained `InstanceOfP` (`94c48d4`, `lib.rs`, `bytecode.rs`):** Printed compound `TYPEP_CONST` specs in `HostCallProfile` and discovered all 13,161 `raw(...)` misses were `(OR REPETITION REGISTER LOOKAHEAD LOOKBEHIND STANDALONE)`, `(OR CHAR-CLASS EVERYTHING)`, etc. Lowered them directly to chained `Dup` + `InstanceOfP` + `JumpIfTruthy` checks.
  - `TYPEP_CONST`: **`20,122 calls (3.634 ms) → 1,371 calls (0.105 ms)` (−97.1% time / −93.2% calls!)**.
  - **`PPCRE-LOGS-10K`:** **`25.86 ms`** vs SBCL `14.53 ms` (**`1.78×` slower — NEW ALL-TIME RECORD!**).
  - `create-scanner x100` (5 runs): **`119.9–126.8 ms`** (**`1.199 ms/pair` run 0**).
- **Zero-sync `FIND-CLASS` + `MEMBER` (`1033b6c`, `bytecode.rs`):** Added zero-sync fast paths for `FIND-CLASS` (`9,608` calls) and `MEMBER` (`12,708` calls, 2-arg default `EQL` and 4-arg `:test` `EQ`/`EQL`/`CHAR=`/`CHAR-EQUAL`).
  - `create-scanner x100` (5 runs): `119.9–126.8 ms` → **`116.6–122.7 ms`** (**`1.166 ms/pair` run 0 — `2.06×` faster run 0 / `4.32×` faster run 4** vs `239.6–529.1 ms` at start!).
  - `PPCRE-LOGS-10K`: `26.11 ms` (`1.81×`), `FLEXI-UTF8-5K`: `0.95 ms` (`12.06×`), `ALEXANDRIA-CSV-5K`: `2.59 ms` (`1.17×`), `JSON-PARSE-2K`: `2.24 ms` (`1.40×`), geomean `1.82×` vs SBCL.
- **Self-healing deopt recompilation (`f940856`, `bytecode.rs`):** Added `jit_deopt_count: u8` and `jit_conservative: bool` to `BytecodeChunk`; after 2 deopts, automatically clears `declared_fixnum_params = 0` and invalidates/recompiles conservatively so no chunk can remain stuck in a native→deopt→VM loop.
- **Contiguous `InstanceSlab` replacing `Vec<Vec<Value>>` (`arena.rs`, `native.rs`, `bytecode.rs`, `lib.rs`):** Flattened `Heap::instances` into `slots: Vec<Value>` + `descs: Vec<(u32, u32)>` + size-bucketed `free_by_len` (`1..=16`) + `all_dirty` tracking for `JitInstDesc`. Eliminates 1 heap allocation per `MAKE-INSTANCE` and replaces `N` `Vec::clone()` calls in `timeline.rs` snapshots with 1 flat `memcpy`.
  - `make check` zero warnings, `make test-ansi` `150/150` (`0.41s`), `gc_and_weak_refs` `7/7` (`0.10s`).
  - `create-scanner x100` (5 runs): **`119.6–123.5 ms`** (`run 3: 119.861 ms`), `cold ASDF trivial-gray-streams`: **`6.9 ms` (`20.09×` faster — all-time record)**, `cl-ppcre`: **`18.6 ms` (`48.41×`)**.
  - `PPCRE-LOGS-10K`: `26.49 ms` (`1.83×`), `FLEXI-UTF8-5K`: `0.95 ms` (`12.03×`), `ALEXANDRIA-CSV-5K`: `2.49 ms` (`1.22×`), `JSON-PARSE-2K`: `2.25 ms` (`1.41×`), **geomean `1.83×` vs SBCL**.
- **Atomic-free `StringSlice { base_idx: u32, start: u32, len: u32 }` (`arena.rs`, `native.rs`, `bytecode.rs`, `lib.rs`, `ansi_symbols.rs`, `debug.rs`, `threads.rs`, `ecosystem_intrinsics.rs`, `rucl-reader`):** Replaced `Arc<str>` in `SpecializedVector::StringSlice` with a `u32` index into an immutable `SpecializedVector::String` slot inside `VectorSlab` (GC-marked cleanly, 12-byte payload vs 24-byte `Arc<str>`, zero byte copies on first slice, zero atomic `fetch_add`/`fetch_sub` on every `SUBSEQ` and GC sweep). Fixed `make_str_mut_at` to always call `mark_dirty` before returning `&mut String`.
  - `make check` zero warnings, `make test-ansi` `150/150` (`0.41s`), `gc_and_weak_refs` `7/7` (`0.10s`), `cow_slices_toggle_global_and_dynamic_local` passed.
  - **`ALEXANDRIA-CSV-5K`:** **`2.41 ms`** (**`1.25×` faster than SBCL `3.02 ms` — NEW ALL-TIME RECORD!**)
  - **Cold ASDF `cl-ppcre`:** **`18.6 ms`** (**`49.03×` faster than SBCL `910.1 ms` — NEW ALL-TIME RECORD!**)
  - `PPCRE-LOGS-10K`: **`25.87 ms`** (`1.81×` slower, `4345000`), `FLEXI-UTF8-5K`: `0.96 ms` (`11.73×`), `JSON-PARSE-2K`: `2.42 ms` (`1.29×`), geomean `1.80×` vs SBCL.
- **Reverted — Futamura-style `char-matcher` chain fusion (`k >= 2`, `perf/closure-chain-fusion`):** Walked immutable `flat_upvals` chains matching the 18-op `char-matcher` template inside `sync_closure_descs` and synthesized a fused standalone chunk with 1 bounds check + `k` inline `Schar`/`CharEq2` checks + 1 tail-call (0 instructions added to `CallIndirect`). `make check` and `make test-ansi` (`150/150`) passed cleanly, **but** `PPCRE-LOGS-10K` moved `25.87 → 26.57 ms` (`1.83×`, geomean `1.80×`). Reverted cleanly back to `def92ee`.
  - **Lesson:** `cl-ppcre`'s own optimizer already collapses multi-char literal runs (`" - "`, `" HTTP/1.1\" "`) into `STR` matchers, so `char-matcher` closures are mostly single punctuation chars (`k == 1`: `'='`, `'.'`, `'['`, `' '`) followed by heterogeneous quantifier/register closures. Real fusion needs to inline **across heterogeneous node kinds** (`char-matcher` ↔ `char-class` ↔ `quantifier` ↔ `register`), not only homogeneous `char-matcher` → `char-matcher` runs.
- **Reverted — General heterogeneous flat-closure tail-chain fusion (`perf/hetero-chain-fusion`):** Constant-folded `Op::GetUpval(u)` → `Op::Const(flat_data[u])` and spliced tail-position `CallIndirect(1); Return` calls across any small loop-free 1-arg flat closures (`<= 128` ops, `depth <= 5`, zero instructions added to `CallIndirect`). `make check` and `make test-ansi` (`150/150` in `0.44s`) passed cleanly, **but** `PPCRE-LOGS-10K` moved `25.87 → 26.72 ms` (`1.87×`, geomean `1.79×`) and `scan-only` measured `22.67–24.76 ms` (median `23.75 ms`, no win over `22.31 ms` baseline). Reverted cleanly back to `be36fba`.
  - **Lesson:** Tail-position `CallIndirect(1); Return` is *already* compiled to **`TailCallIndirect` (`BR x15`)** — a single branch-predicted register jump with zero prologue/epilogue. Splicing tail callees only removes `BR x15` while enlarging I-cache footprint. The remaining gap (`~22.3 ms` scan-only vs SBCL `14.3 ms`) is **non-tail** `CallIndirect` hops (`REGISTER` wrapper restoring `*reg-starts*`/`*reg-ends*`) and repeated dynamic-symbol reloads (`*string*`, `*end-pos*`, `*reg-starts*`, `*reg-ends*`) inside each node.
- **SoA `SymbolTable::values: Vec<Value>` split (`perf/soa-symbol-values` → `main`):** `SymbolEntry` is `#[repr(C, align(64))]` (1 symbol per 64-byte L1 cache line), so every `GetGlobal`/`SetGlobal`/`BindDynamic`/`UnbindDynamic` pulled 56 bytes of cold metadata into L1. Moved `value` into a dense `values: Vec<Value>` column (8 symbol values per cache line, `lsl #3` vs `lsl #6`, `sym_values_ptr` at `JitRuntimeCtx` offset 344; `SymbolEntry.function` now at offset 0). Migrated all callers across `rucl-core`, `rucl-jit`, `rucl-vm`, `rucl-mcp`, `rucl-cli` (single source of truth, zero mirror).
  - `make check` zero warnings, `make test-ansi` **`150/150` (`0.41s`)**, `gc_and_weak_refs` **`7/7` (`0.10s`)**.
  - **`ALEXANDRIA-CSV-5K`:** **`2.42 ms`** (**`1.26×` faster than SBCL `3.04 ms` — NEW ALL-TIME RECORD RATIO!**).
  - `PPCRE-LOGS-10K`: **`26.11 ms`** (`1.81×` vs SBCL `14.39 ms`, `scan-only` `22.36–23.98 ms` / median `23.02 ms`), `FLEXI-UTF8-5K`: **`0.95 ms`** (`11.97×`), `JSON-PARSE-2K`: **`2.26 ms`** (`1.38×`), **geomean `1.84×` vs SBCL** (prototype peak **`1.87×`**).
  - Cold ASDF `cl-ppcre`: **`18.6 ms`** (**`48.76×` faster**).
- **SBCL 2.6.9 vs RUCL (`6840de6`) 14-row dissection + 9-row microbenchmark (`--no-userinit --no-sysinit`):**
  - **Key surprise:** On macro/wrapper overhead (`register-groups-bind`, `do-register-groups`, `parse-integer`, `string=`), RUCL is already **faster** than SBCL (`+1.77 ms` vs `+3.16 ms`).
  - **True remaining gap (pure JIT ARM64 code inside `cl-ppcre:scan`):**
    - `1M schar + char=`: RUCL `2.15 ms` vs SBCL `1.26 ms` (`1.71×`)
    - `1M non-tail funcall leaf`: RUCL `3.71 ms` vs SBCL `2.12 ms` (`1.75×`)
    - `10k scan [([^]]+)]`: RUCL `4.62 ms` vs SBCL `2.45 ms` (`1.89×` — adding `\[`, capture group, `\]` added `+1.57 ms` on RUCL vs `+0.13 ms` on SBCL)
    - `kv: \w+= 10k`: RUCL `5.55 ms` vs SBCL `3.04 ms` (`1.83×`), `ln: ip-user-ts 10k`: RUCL `7.55 ms` vs SBCL `3.90 ms` (`1.94×`).
- **Heap-first `Schar` + single-mask `KIND_ASCII_STR`/`KIND_ASCII_STR_RO` check (`98321d9`, `arm64.rs`):** Reordered `emit_indexed_read` (`!allow_general_and_u8`) so heap `TAG_VECTOR` ASCII strings execute with zero taken branches (moving `ShortStr` after), and collapsed the two `kind` compares (`2` / `6`) into `and_w_imm_not4(15, 12); cmp_w_imm12(15, 2)`.
  - `make check` zero warnings, `make test-ansi` `150/150` (`0.41s`).
  - **`PPCRE-LOGS-10K`:** **`25.75 ms`** (`1.77×` vs SBCL `14.54 ms`, `4345000`), **`FLEXI-UTF8-5K`:** **`0.92 ms`** (**`12.53×` faster** vs SBCL `11.49 ms`).
  - `dissect`: `kv: \w+= 10k` `5.55 → 4.96 ms` (−10.6%), `FULL scan-only 10k` `19.69 → 19.25 ms` (−2.2%), `micro: [([^]]+)]` `4.62 → 4.28 ms` (−7.4%).
- **Fused `Schar; Const(ascii_char); CharEq2` (+ optional `JumpIfFalse`/`JumpIfTrue`) (`4e0fdab`, `arm64.rs`):** Added `ColdStub::ScharEqConst` and fused `Schar; Const(ascii_char); CharEq2` directly into `ldrb w14, [x13, x10]; cmp w14, #ch_byte`, eliminating intermediate character boxing and both redundant char tag checks (zero deopts on Unicode strings via `FALLBACK_SCHAR` cold stub).
  - `make check` zero warnings, `make test-ansi` `150/150` (`0.43s`).
  - **`PPCRE-LOGS-10K`:** **`25.57 ms`** (**`1.76×` vs SBCL `14.52 ms` — NEW ALL-TIME RECORD!**).
  - **`FLEXI-UTF8-5K`:** **`0.91 ms`** (**`12.51×` faster — NEW ALL-TIME LOW ms!**).
  - **`JSON-PARSE-2K`:** **`2.20 ms`** (**`1.45×` faster vs SBCL `3.18 ms` — NEW ALL-TIME RECORD!**).
  - **`ALEXANDRIA-CSV-5K`:** `2.54 ms` (`1.23×` faster).
  - **Real-world geometric mean:** **`1.88×` vs SBCL** (**NEW ALL-TIME RECORD**, beating `1.87×` prototype peak).
  - Microbenchmarks: `1M schar + char=` `2.15 → 1.81 ms` (−15.8%), `1M non-tail funcall leaf` `3.71 → 3.33 ms` (−10.2%), `dissect: kv: \w+ 10k` `0.77 → 0.71 ms` (`1.04×` vs SBCL `0.68 ms`), `rx-kv scan only` `8.24 → 7.82 ms` (−5.1%).
- **Reverted — Non-closure `CallIndirect` save/restore elision (`arm64.rs`):** Skipping `stp`/`ldp` save/restore of `(cur_closure_idx, cur_upvals_ptr)` when `!caller_is_closure && !has_host_make_closure` dropped `PPCRE-LOGS-10K` **`25.57 → 25.29 ms` (`1.74×`)** and cold ASDF `cl-ppcre` to **`18.3 ms` (`49.57×`)**, **but** failed `micro_ppcre_ops.lisp` with `PPCRE-SYNTAX-ERROR: Unknown token 0 in parse tree`. Reverted cleanly (would need to also guard `ColdStub::HostFallback` closure ops / `cur_closure_idx` invariants before retrying).
- **Reverted — Stack-slot loop-invariant `GetGlobal` hoisting (`arm64.rs`):** Detected pure single-entry backward loops and hoisted `GetGlobal(sym)` via a non-trapping preheader `ldr`→`str [sp, #hoist_off]` plus `ldr [sp, #hoist_off]; cmp UNBOUND` inside the loop. `bench_hoist_global.lisp` #1 moved `3.04 → 3.26 ms` (note: RUCL's SoA `GetGlobal` at `3.04 ms` is already **1.69× faster than SBCL's `5.14 ms`**!), `PPCRE-LOGS-10K` moved `25.57 → 25.92 ms` (`1.79×`), geomean `1.88× → 1.85×`. Reverted cleanly.
  - **Lesson:** Spilling a hoisted global to `[sp, #hoist_off]` while still checking `cmp #UNBOUND` every iteration loses to an L1-resident SoA `sym_values[sym_raw]` load on Apple Silicon. To beat `3.04 ms` (and reach `2.33 ms` or SBCL's `1.62 ms`), a hoisted global must live in a **callee-saved register** (or hoist the string's `(data_ptr, len)` descriptor out of `Schar` as well!).
- **Dataflow-proven fixnum index guard elision in `Schar`, `ScharEqConst`, `Aref` (`arm64.rs`):** Elided `tst rb, #7; b.ne fallback` whenever `layout.fixnum_masks[pc]` proves the index slot is a fixnum.
  - `make check` zero warnings, `make test-ansi` `150/150` (`0.42s`).
  - **`JSON-PARSE-2K`:** **`2.17 ms`** (**`1.47×` faster vs SBCL `3.19 ms` — NEW ALL-TIME RECORD!**).
  - **`ALEXANDRIA-CSV-5K`:** **`2.49 ms`** (`1.25×` faster), **`PPCRE-LOGS-10K`:** `25.61 ms` (`1.77×`), geomean `1.87×` vs SBCL.
  - Microbenchmarks: `bench_hoist_global` #1 `3.04 → 2.93 ms` (−3.6%), #2 `2.33 → 2.06 ms` (**−11.6%** vs SBCL `1.62 ms`), `dissect: rx-line scan only` `10.63 → 10.27 ms` (−3.4%), `rx-kv scan only` `7.82 → 7.69 ms` (−1.7%), `create-scanner` `1.07 → 1.01 ms`.
- **Dataflow-proven fixnum index guard elision in `SetElem` (`d20c64f`, `arm64.rs`):** Elided `tst rb, #7; b.ne fallback` in `emit_set_elem` when `layout.fixnum_masks[pc]` proves `d - 2` is a fixnum. `make check` zero warnings, `make test-ansi` `150/150` (`0.41s`). `micro: 10k scan [([^]]+)]` `4.28 → 4.21 ms`, `1M schar + char=` `1.82 → 1.76 ms`, cold ASDF `trivial-gray-streams` **`6.8 ms` (`20.19×` faster — new record)**.
- **Root-cause documented — Why non-closure `CallIndirect` cannot skip `(cur_closure_idx, cur_upvals_ptr)` save/restore:** Even guarding all 4 inline upval `JitOp`s + all 4 closure `HostCall` ops (`MAKE_CLOSURE`, `GET_UPVAL`, `SET_UPVAL`, `FALLBACK_ADD_CONST_UPVAL`) still failed `micro_ppcre_ops.lisp` (`PPCRE-SYNTAX-ERROR: Unknown token 0`) and `dissect_ppcre.lisp` (`TYPE-ERROR: Expected an ARRAY`). **Exact root cause:** `CallExtern` / `CallGeneric` / `CallSelf` do NOT save/restore `(cur_closure_idx, cur_upvals_ptr)`, so a `closure → CallExtern → non-closure → CallIndirect(closure)` chain silently clobbers the outer closure's upval context. Because `CallIndirect` itself acts as the callee-preserves barrier, skipping its save/restore is unsafe unless `CallExtern` also saves/restores (which would be slower overall). Reverted cleanly back to `d20c64f`.
- **Branchless 128-bit bitmask `CharPred` (`Alphanumeric`, `Alpha`, `Digit`) (`arm64.rs`):** Replaced the 18-insn / 4-branch `Alpha` and `Alphanumeric` checks with 100% branchless 128-bit bitmasks (`lo = 0x03FF_0000_0000_0000`, `hi = 0x07FF_FFFE_07FF_FFFE` via `movz`/`movk` + `tst_imm_bit(11, 6)` + `csel` + `lsrv` + `tst_imm1` + `emit_select_bool`), and replaced `Digit`'s branch with `csel`.
  - `make check` zero warnings, `make test-ansi` `150/150` (`0.42s`).
  - **`PPCRE-LOGS-10K`:** **`25.42 ms`** (`1.77×` vs SBCL `14.39 ms` — **NEW ALL-TIME LOW ms!**).
  - **`JSON-PARSE-2K`:** **`2.09 ms`** (**`1.49×` faster vs SBCL `3.10 ms` — NEW ALL-TIME RECORD!**).
  - `micro: 10k scan \w+= (long)` `27.56 → 26.50 ms` (**−1.06 ms, −3.8%**), `micro: 1M svref + setf svref` `2.75 → 2.62 ms`, `dissect: rx-line rgb+parse` `10.60 → 10.46 ms`, `kv: [0-9]+` `1.19 → 1.13 ms`.
  - Real-world geometric mean: **`1.87×` vs SBCL**.
- **Fused `Schar; CharPred(Alpha/Alphanumeric/Digit)` (+ optional `JumpIfNil`/`JumpIfTruthy`) (`c7fbfd1`, `arm64.rs`):** Added `ColdStub::ScharPred` and fused `Schar; CharPred` directly on heap ASCII strings (`KIND_ASCII_STR`/`KIND_ASCII_STR_RO`), skipping char boxing, char tag check, `<= 127` ASCII check, and `ShortStr` branch (zero deopts on Unicode/`ShortStr`/errors).
  - `make check` zero warnings, `make test-ansi` `150/150` (`0.43s`).
  - **`PPCRE-LOGS-10K`:** **`25.21 ms`** (`1.76×` vs SBCL `14.29 ms` — **NEW ALL-TIME LOW ms!**; first run `26.22 ms` jitter, confirmation `25.21 ms`).
  - **`FLEXI-UTF8-5K`:** `0.94 ms` (`12.27×`), **`ALEXANDRIA-CSV-5K`:** `2.46 ms` (`1.23×`), **`JSON-PARSE-2K`:** `2.13 ms` (`1.46×`), **geomean `1.88×` vs SBCL**.
  - Dissection/micro: `rx-kv do-groups+parse` `9.87 → 9.52 ms` (new low), `kv: \w+=[0-9]+` `4.57 → 4.50 ms` (new low), `micro: ^ip - (w+)` `3.43 → 3.21 ms` (−6.4%), `micro: w+ (long)` `0.50 → 0.49 ms`, `micro: w+= (long)` `26.50 → 26.35 ms`.
- **Reverted — Co-locate `cur_closure_idx` at offset `204` next to `cur_upvals_ptr` (`192`) (`native.rs`, `arm64.rs`):** Swapped `cur_closure_idx` from offset `80` into dead `cur_upvals_pad` at `204`. `micro: [([^]]+)]` hit `4.05 ms` and run 1 geomean hit `1.89×`, **but** `PPCRE-LOGS-10K` moved `25.21 → 26.09 / 26.42 ms` (`1.81× / 1.79×`) and `FLEXI-UTF8-5K` `0.94 → 0.96 / 0.98 ms`. Reverted cleanly back to `c7fbfd1`.
  - **Lesson:** Offset `204` shares a cache line with read-mostly `native_closures_ptr` (208), `mv_val1` (224), and `ht_descs_ptr` (232), so dirtying `cur_closure_idx` on every `CallIndirect` adds store-buffer/line pressure, whereas offset `80` sits on an already-hot line (`host_status`/`mv_active`).
- **`vec_descs_len` bounds-check elision across all 6 ARM64 sites + `PARSE-INTEGER` `and_w_imm_not4` (`arm64.rs`):** Enforced invariant that `vec_descs` covers every live heap `TAG_VECTOR` index in JIT (synced by `refresh_jit_ctx` before entry and after every allocating `host_call`), removing 3 instructions + 1 load + 1 branch from `Schar`, `ScharEqConst`, `ScharPred`, `Aref`, `SetElem`, `Length`, and `PARSE-INTEGER`.
  - `make check` zero warnings, `make test-ansi` `150/150` (`0.43s`).
  - **`JSON-PARSE-2K`:** **`2.07 ms`** (**`1.53×` faster vs SBCL `3.17 ms` — NEW ALL-TIME RECORD!**).
  - **`Real-world geometric mean`:** **`1.89×` vs SBCL** (**NEW ALL-TIME RECORD!**).
  - **`PPCRE-LOGS-10K`:** `25.56 / 25.83 ms` (`1.76× / 1.79×`), **`FLEXI-UTF8-5K`:** `0.94 ms` (`12.17×`), **`ALEXANDRIA-CSV-5K`:** `2.49–2.52 ms` (`1.24× / 1.22×`).
  - **Every single microbenchmark & dissection hit a new all-time low:**
    - `dissect: FULL scan-only 10k`: `19.18 →` **`18.64 ms`** (**broke `19 ms`!**)
    - `dissect: FULL ppcre-logs 10k`: `21.73 →` **`21.00 ms`** (−0.73 ms)
    - `dissect: rx-kv do-groups+parse 10k`: `9.52 →` **`9.23 ms`**
    - `dissect: rx-kv scan only 10k`: `7.69 →` **`7.47 ms`**
    - `dissect: rx-line scan only 10k`: `10.27 →` **`10.12 ms`**
    - `micro: 1M non-tail funcall leaf`: `3.33 →` **`2.97 ms`** (**broke `3.0 ms`!**)
    - `micro: 1M schar + char=`: `1.82 →` **`1.67 ms`** (**−22.3%** from `2.15 ms`!)
    - `micro: 1M svref + setf svref`: `2.62 →` **`2.42 ms`** (**−17.7%** from `2.94 ms`, `1.07×` vs SBCL `2.25 ms`!)
    - `micro: 10k scan \w+= (long)`: `26.35 →` **`25.48 ms`** (−2.20 ms from `27.68 ms`!)
    - `bench_hoist_global` #1: `2.93 →` **`2.73 ms`** (**`1.88×` faster than SBCL `5.14 ms`!**)
    - `bench_hoist_global` #2: `2.06 →` **`1.97 ms`** (**broke `2.0 ms`!**)
- **Register-hoisted `(x26 = data_ptr, x27 = len)` for pure `Schar` loops (`arm64.rs`):** When `layout.max_slots <= 7`, caches a loop-invariant heap ASCII string's `(data_ptr, len)` in unused callee-saved `x26`/`x27` once before `op_offsets[start]` (with `x26 = 0` sentinel for unbound/`ShortStr`/Unicode), used across `Schar`, `ScharEqConst`, and `ScharPred`.
  - `make check` zero warnings, `make test-ansi` `150/150`.
  - **`bench_hoist_global` #1:** `2.73 →` **`2.38 ms`** (**−12.8%, `2.16×` faster than SBCL `5.14 ms`!**)
  - **`PPCRE-LOGS-10K`:** **`25.34 ms`** (`1.76×` vs SBCL `14.37 ms`), **`JSON-PARSE-2K`:** **`2.08 ms`** (**`1.50×` faster**), **`ASDF cold load cl-ppcre`:** **`18.4 ms`** (**`49.17×` faster**), **geomean `1.88×` vs SBCL**.
  - Micro/dissection lows: `micro: 10k scan [^]]+` **`3.06 ms`**, `dissect: kv: \w+=[0-9]+` **`4.43 ms`**, `dissect: ln: ip` **`1.43 ms`**.
- **Elided `closure_descs_len` bounds check in `CallIndirect` (`arm64.rs`):** Removed 3 instructions + 1 load + 1 branch (`ldr w10, [x28, #320]; cmp w9, w10; b.hs miss_cold`) from every closure hop (tail and non-tail), matching the `vec_descs_len` invariant in `486f2c0`.
  - `make check` zero warnings, `make test-ansi` `150/150` (`0.42s`).
  - **`JSON-PARSE-2K`:** **`2.01 ms`** (**`1.55×` faster vs SBCL `3.12 ms` — NEW ALL-TIME RECORD!**).
  - **`FLEXI-UTF8-5K`:** **`0.93 ms`** (**`12.26×` faster**), **geomean `1.88×` vs SBCL**.
  - Dissection/micro lows: `rx-line scan only` **`10.01 ms`** (−0.56 ms), `rx-line rgb+parse` **`10.45 ms`**, `kv: [0-9]+` **`1.11 ms`**, `kv: =[0-9]+` **`0.75 ms`**, `FULL scan-only` **`18.58 ms`**, `micro: [^]]+` **`2.98 ms`** (broke `3.0 ms`!), `micro: [([^]]+)]` **`4.05 ms`**.
- **Reverted — Per-closure `CallDirectClosure` specialization (`native.rs`, `arm64.rs`, `lib.rs`, `bytecode.rs`):** Added `JitOp::CallDirectClosure { argc, c_idx }` and re-lowered/re-compiled flat closures in `sync_closure_descs` (replacing `GetFlatUpval(u); ...; CallIndirect(1)` with `Const(target_c); ...; CallDirectClosure { argc: 1, c_idx }`). Steady-state micro/dissection hit new lows (`micro: [^]]+` **`2.83 ms`**, `micro: [([^]]+)]` **`3.95 ms`**, `dissect: kv: \w+=` **`4.83 ms`**, `dissect: ln: ip-user-ts` **`7.26 ms`**, `dissect: FULL scan-only` **`18.54 ms`**), **but** `bench_realworld_libs_vs_sbcl.py` regressed `PPCRE-LOGS-10K` `25.56 → 28.21 / 28.34 ms` (`1.96× / 1.95×`), `JSON-PARSE-2K` `2.01 → 2.54 ms` (`1.26×`), and geomean `1.88× → 1.72×`. Reverted cleanly back to `17bdaee`.
  - **Lesson:** `bench_realworld_libs_vs_sbcl.py` times `cl-ppcre:create-scanner` inside `PPCRE-LOGS-10K`, so eagerly re-compiling per-closure clones inside `sync_closure_descs` adds `~2.7 ms` of startup cost that outweighs the `~0.1–0.3 ms` runtime gain on a 10k-line scan! Direct-call specialization must be **call-count gated** (only after a closure runs hot, never during `create-scanner`!) or baked into the **shared** chunk without per-closure recompilation.
- **Reverted — `CallDirectClosure` v2 (hoisted `build_fast_builtin_ids`, arity-1 flat register-entry only, cap 128):** Even when run uncontested, still regressed relative ratios (`PPCRE-LOGS-10K` `1.81× → 1.97×`, `JSON-PARSE-2K` `1.48× → 1.25×`, geomean `1.88× → 1.72×`). Reverted cleanly back to `5a8d3a8`.
- **Heap-first `emit_subseq` + empty `vector_meta` skip (`5a8d3a8`, `arm64.rs`, `bytecode.rs`):** Checked `TAG_VECTOR` heap ASCII strings before `ShortStr`, collapsed `KIND_ASCII_STR`/`KIND_ASCII_STR_RO` with `and_w_imm_not4`, and short-circuited `self.heap.vector_meta.is_empty()` in `sync_new_jit_vec`. `make check` zero warnings, `make test-ansi` `150/150`.
- **Skip `s.is_ascii()` scan in `SUBSEQ` via `known_ascii` hint (`arena.rs`, `lib.rs`, `bytecode.rs`):** Passed `known_ascii = (jit_vec_descs[idx].kind & !4) == 2` from `host_op::SUBSEQ` into `alloc_subseq_str_hint`, turning `slice_bounds` from O(len) byte scanning to O(1) on every `SUBSEQ` of an ASCII string.
  - **`PPCRE-LOGS-10K`:** **`24.96 ms`** (**`1.72×` vs SBCL `14.49 ms` — NEW ALL-TIME RECORD, BROKE `25 ms`!**).
  - **`dissect: FULL scan-only 10k`:** **`17.68 ms`** (**NEW ALL-TIME LOW, BROKE `18 ms`!**).
  - **`ASDF cold load cl-ppcre`:** **`18.0 ms`** (**`51.23×` faster vs SBCL `923.8 ms` — NEW ALL-TIME RECORD!**).
  - **`ASDF cold load alexandria`:** **`9.3 ms`** (**`47.70×` faster**), **`trivial-gray-streams`:** **`6.8 ms`** (**`19.64×` faster**).
  - `JSON-PARSE-2K`: `2.07 ms` (`1.43×`), `FLEXI-UTF8-5K`: `0.96 ms` (`11.33×`), `ALEXANDRIA-CSV-5K`: `2.54 ms` (`1.20×`).
  - Fresh Quicklisp restore confirmation (`477aa72`): **`JSON-PARSE-2K` `2.08 ms` (`1.57×` faster — NEW ALL-TIME RECORD!)**, **`geomean 1.91×` vs SBCL (NEW ALL-TIME RECORD — BROKE `1.90×`!)**, `PPCRE-LOGS-10K` `25.40 ms` (`1.75×`).
- **`APPLY` fast path for closures/builtins/bytecode (`lib.rs`):** Dispatched `Some((0..=2, _))` directly through `call_function_fast` instead of `LexicalEnv::new()` + `apply_function` (leaving `(3, gf)` / `(4, native_closure)` on `apply_function` to preserve `CALL-NEXT-METHOD` semantics).
  - `make check` zero warnings, `make test-ansi` `150/150` (`0.67s`).
  - **`create-scanner x100`:** `144.00 →` **`136.22 ms` (`1.362 ms/pair`, −7.78 ms / −5.4%!)**.
- **Per-class custom-init check in `%MAKE-INSTANCE` (`lib.rs`):** Replaced the global `gf.methods.len() > 1` check with a per-class `meta.cpl` check (matching the bootstrap `T` / `STANDARD-OBJECT` primary methods in `ansi_symbols.rs:8645,8654`). Because `cl-ppcre` only defines `initialize-instance :after ((str str))`, 11 of 12 `cl-ppcre` classes now bypass `INITIALIZE-INSTANCE` + `SHARED-INITIALIZE` + both `APPLY` calls and go straight to `eval_class_initargs` + `alloc_instance`.
  - `make check` zero warnings, `make test-ansi` `150/150` (`0.61s`).
  - **`b#92 APPLY` (`create-scanner x100`):** `38,431 →` **`21,959` calls (−16,472 calls, −42.9%!)**.
  - **`CALL_BUILTIN` (`create-scanner x100`):** `41,325 →` **`24,853` calls**, `40.851 →` **`25.577 ms` (−37.4%!)**.
  - **`PPCRE-LOGS-10K`:** **`1.63×` vs SBCL** (broke `1.70×`! `1.60×` / `1.63×`), **`geomean 1.92×` vs SBCL** (confirmed all-time record!).
  - **`ASDF cold load trivial-gray-streams`:** **`20.90×` faster** (new record!), `split-sequence` **`52.28×`**, `cl-ppcre` **`51.53×`**.
- **Direct `MAKE-INSTANCE` → `rucl::%make-instance` dispatch in `host_op::CALL_GLOBAL` (`lib.rs`, `bytecode.rs`):** Bypassed the 2 bootstrap `MAKE-INSTANCE` methods (`symbol` and `t`) and both `APPLY` calls whenever `gf.methods.len() == 2` and both are unspecialized primary methods (100% ANSI-exact if any custom `defmethod make-instance` is added).
  - `make check` zero warnings, `make test-ansi` `150/150` (`0.41s`).
  - **`b#92 APPLY` (`create-scanner x100`):** `21,959 →` **`5,247` calls** (**−86.3% total from `38,431`!**).
  - **`CALL_BUILTIN` (`create-scanner x100`):** `25.577 →` **`5.472 ms`** (**−86.6% total from `40.851 ms`!**).
  - **`create-scanner x100` (unprofiled):** `136.22 →` **`129.29 ms` (`1.293 ms/pair`, −10.2% total from `144.00 ms`!)**.
  - **Total `host_calls` (profiled):** `633.990 →` **`525.588 ms`** (**−161 ms total from `686.496 ms`!**).
  - Real-world suite: `FLEXI-UTF8-5K` **`12.45×` faster** (`0.94 ms`), `JSON-PARSE-2K` **`1.50×` faster** (`2.11 ms`), `ALEXANDRIA-CSV-5K` **`1.23×` faster** (`2.46 ms`), `PPCRE-LOGS-10K` `25.79 ms` (`1.77×`), **geomean `1.90×` vs SBCL**.
- **Skip `GetGlobal` before hoisted `Schar`/`ScharEqConst`/`ScharPred` when `x26 != 0` (`arm64.rs`):** Avoided 6 instructions + 2 dependent loads on every character iteration of a hoisted global-string loop while retaining the full cold `GetGlobal` fallback when `x26 == 0`.
  - `make check` zero warnings, `make test-ansi` `150/150` (`0.41s`).
  - **Dissection lows:** `rx-line scan only 10k` `10.01 →` **`9.96 ms`** (**broke `10 ms`!**), `ln: ip 10k` `1.43 →` **`1.39 ms`** (**broke `1.4 ms`!**), `ln: ip-user-ts 10k` `7.40 →` **`7.15 ms`** (−0.25 ms), `rx-kv do-groups+parse` `9.23 →` **`9.20 ms`**, `bench_hoist_global` #1 `2.38 →` **`2.31 ms`** (**`2.23×` faster than SBCL `5.14 ms`!**).
  - Real-world suite: `JSON-PARSE-2K` **`2.05 ms`** (**`1.54×` faster**), `PPCRE-LOGS-10K` `25.50 ms` (`1.76×`), `FLEXI-UTF8-5K` `0.95 ms` (`12.03×`), `ALEXANDRIA-CSV-5K` `2.53 ms` (`1.23×`), **geomean `1.90×` vs SBCL**.
- **Zero-FFI inline `StringSlice` `SUBSEQ` bump pool (`native.rs`, `arm64.rs`, `lib.rs`, `gc.rs`, `bytecode.rs`):** Added a 256-slot pre-allocated `StringSlice` vector-ID pool + 16-byte `JitStrSliceEntry` write-log on `JitRuntimeCtx` (`offsets 352..384`), flushed cleanly to `VectorSlab` before any non-`SUBSEQ` host call, on JIT exit, and cleared on GC (`#![forbid(unsafe_code)]` preserved outside `rucl-jit`). Verified exact `10000 / 256 = 39` refills and zero aliasing (`ok=600`).
  - `make check` zero warnings, `make test-ansi` `150/150` (`0.42s`).
  - **`JSON-PARSE-2K`:** **`1.93 ms`** (**`1.65×` faster vs SBCL `3.17 ms` — BROKE `2.0 ms`, NEW ALL-TIME RECORD!**).
  - **`PPCRE-LOGS-10K`:** **`24.99 ms`** (**`1.73×` vs SBCL `14.46 ms` — BROKE `25.0 ms`! Checksum `4345000`.**).
  - **`dissect: FULL ppcre-logs 10k`:** `21.48 →` **`20.91 ms`** (**broke `21.0 ms`, all-time low!**).
  - **`SUBSEQ` host calls (`dissect`):** `80,000` (`4.815 ms`) → **`4` (`0.019 ms`, −99.6%!)**; total `host_calls`: `101,987 →` **`19,919` (−80.5%!)**.
  - **Real-world geometric mean:** **`1.92×` vs SBCL** (tied all-time record!).
- **Disjoint `GeneralSlice` slab allocator for `make-array` pool refill (`275934f`, `arena.rs`, `native.rs`, `bytecode.rs`, `lib.rs`, `ansi_symbols.rs`, `debug.rs`, `ecosystem_intrinsics.rs`, `threads.rs`, `reader/lib.rs`):** Isolation benchmarks (`bench_str_gap.lisp`, `bench_reg_micro.lisp`, `bench_alloc_compare.lisp`, `bench_make_array_scaling.lisp`) proved matchers (`1.11×–1.37×`) and extra `register` closures (`0.98×`) were already near/faster than SBCL, while `make-array 1..7 :initial-element nil` (`82,500` calls in `PPCRE-LOGS-10K`) was **`15.7–20.4 ns/vec`** (5.6–7.3× slower than `cons` `2.8 ns`) due to 64 individual `malloc`/`free` calls per `REFILL`. Added fixed-length, disjoint, mutable `SpecializedVector::GeneralSlice { base_idx, start, len }` (keeps `size_of::<SpecializedVector>() == 32`, zero `arm64.rs` changes, zero CoW on writes, GC traces only live `[start..start+len]` and marks `base_idx` directly so dead sibling slices never retain garbage) and switched `REFILL` to `alloc_general_slab_batch(b, 64, NIL)` (1 `malloc` per 64 vectors, −98.4%).
  - `make check` zero warnings, `make test-ansi` `150/150` (`0.43s`).
  - **`make-array` microbenchmarks:** `100k (make-array 1 nil)` `1.57 →` **`0.86 ms` (−45.2%)**, `100k (make-array 1 42)` `1.79 →` **`0.83 ms` (−53.6%)**, `100k (make-array 7 nil)` `2.04 →` **`1.05 ms` (−48.5%)**, `300k make-array 1 :init nil` `4.74 →` **`2.64 ms` (−44.3%)**, `300k make-array 7 :init nil` `5.60 →` **`3.19 ms` (−43.0%)**.
  - **`PPCRE-LOGS-10K`:** **`24.15 ms`** (**`1.67×` slower vs unthrottled SBCL `14.49 ms` — NEW ALL-TIME RECORD, −0.84 ms!**; first run `24.91 ms` / `1.71×`, checksum `4345000`).
  - `FLEXI-UTF8-5K` `0.98–0.99 ms` (`11.41×–11.59×`), `ALEXANDRIA-CSV-5K` `2.59–2.72 ms` (`1.12×–1.19×`), `JSON-PARSE-2K` `1.99 / 2.54 ms` (`1.57× / 1.24×`), cold ASDF `cl-ppcre` `18.6 ms` (`50.46×`).
- **Reverted — Incremental `jit_closure_descs` push/patch (`bytecode.rs`):** `profile_create_jit.lisp` showed `create-scanner` growing `0.996 → 1.419–1.747 ms/pair` after 300 pairs (`SBCL: 0.015 ms/pair`). Replacing `jit_closure_descs_dirty = true` with O(1) push in `MAKE_CLOSURE` + in-place patch on compile/invalidate shaved `warm(300)` slightly (`1.747 → 1.488 ms`) but stayed neutral on `100 pairs` (`128.01 → 130.57 ms`) and hit a `SIGSEGV` in `make test-ansi`. Reverted cleanly back to `275934f`.
  - **Root cause for `create-scanner` gap (`1.05 ms/pair` vs SBCL `0.015 ms/pair`):** not `jit_closure_descs` rebuild, but `584` `CALL_GLOBAL` + `690` `SLOT_SET` + `402` `RUCL_INSTANCE_OF_P` + `76` `CALL_SETF_FN` + `72` `MAKE_CLOSURE` + `52` `APPLY` + `214` `BOX_LOCAL` host calls per pair (plus `self.closures` growing monotonically).
- **Fused `Schar; GetFlatUpval(up_idx); CharEq2` (+ optional `JumpIfNil`/`JumpIfTruthy`) (`arm64.rs`):** Added `ColdStub::ScharEqUpval` for `cl-ppcre`'s single-character `str` matcher (`(char= (schar *string* start-pos) chr)` used for `\[`, `\]`, `=`, `-`, `.`, `"`, `:`, etc.), eliminating char boxing, the `schar` tag check, and stack-slot round-trips on heap ASCII strings (zero deopts on Unicode/non-Latin-1 upvals).
  - `make check` zero warnings, `make test-ansi` `150/150` (`0.41s`).
  - **`PPCRE-LOGS-10K`:** **`23.72 ms`** (**`1.64×` slower vs unthrottled SBCL `14.43 ms` — BROKE `24.0 ms`, NEW ALL-TIME RECORD!** Checksum `4345000`; `−1.27 ms` total from `a2057c7`'s `24.99 ms`!).
  - **`dissect` all-time lows:** `rx-line scan only 10k` **`9.87 ms`** (broke `10 ms`!), `rx-line rgb+parse 10k` **`10.05 ms`** (−0.63 ms), `rx-kv scan only 10k` **`7.03 ms`** (−0.43 ms), `rx-kv do-groups+parse 10k` **`8.40 ms`** (−0.51 ms, **`1.19×` vs SBCL `7.08 ms`!**).
  - `JSON-PARSE-2K` **`1.93 ms`** (`1.62×` faster), `ALEXANDRIA-CSV-5K` **`2.53 ms`** (`1.21×` faster), `FLEXI-UTF8-5K` **`0.99 ms`** (`11.47×` faster), **geomean `1.92×` vs SBCL**.
- **Elide redundant RHS char-tag check in `JitOp::CharEq2` when RHS is `JitOp::Const(char)` (`arm64.rs`):** Removes 3 instructions + 1 branch on every `(char= ch #\const)` (e.g., `[^]]+` matcher & JSON lexer).
  - `make check` zero warnings, `make test-ansi` `150/150` (`0.41s`).
  - **`JSON-PARSE-2K`:** **`1.86 ms`** (**`1.67×` faster vs SBCL `3.10 ms` — BROKE `1.90 ms`, NEW ALL-TIME RECORD!**).
  - **Real-world geometric mean:** **`1.93×` vs SBCL** (**NEW ALL-TIME RECORD!**).
  - **`PPCRE-LOGS-10K`:** **`23.78 ms`** (`1.65×` vs SBCL `14.41 ms`, solidly under `24 ms`), `FLEXI-UTF8-5K` **`0.97 ms`** (`11.62×` faster), `ALEXANDRIA-CSV-5K` **`2.51 ms`** (`1.19×` faster).
- **`and_imm_0xfff` callable dispatch cleanup (`8d809fc`, `arm64.rs`):** Collapsed 3 `movz #0xFFF; and` pairs into single-instruction `and_imm_0xfff` (`PPCRE-LOGS-10K` `24.23 ms` / `1.67×`, `JSON-PARSE-2K` `1.88 ms` / `1.67×`, geomean `1.93×`).
- **Hot-gated `CallDirectClosure` closure-chain specialization (`native.rs`, `arm64.rs`, `lib.rs`, `bytecode.rs`):** Added `JitOp::CallDirectClosure { argc, c_idx }` (skips tag check, `arity_packed` check, kind-2/builtin dispatch, and variadic range check; supports tail `BR x15`) triggered only when `try_call_bc_reusing_ctx` hits `exec_count == 256` (BFS cap 64 over reachable flat `0x005` closures, zero mutation of shared `jit_entries`). Eliminated the `+2.7 ms` `create-scanner` startup regression from eager v1/v2 (`create-scanner`: **`1.02 ms`**).
  - `make check` zero warnings, `make test-ansi` `150/150` (`0.41s`).
  - **`Real-world geometric mean`:** **`1.95×` vs SBCL** (**NEW ALL-TIME RECORD — closing in on `2.0×`!**).
  - **`JSON-PARSE-2K`:** **`1.86 ms`** (**`1.74×` faster vs SBCL `3.23 ms` — NEW ALL-TIME RECORD!**).
  - **`PPCRE-LOGS-10K`:** **`23.94 ms`** (`1.65×` vs SBCL `14.48 ms`, checksum `4345000`), **`rx-line rgb+parse 10k`:** **`9.99 ms`** (broke `10 ms`!), **`rx-kv scan only 10k`:** **`6.97 ms`** (broke `7 ms`!).
- **Reverted — Widen `CallDirectClosure` hot gate to `256..=4096` every 256 calls + `Sub2` (`dbf626a` → reverted by `ff6db47`, `bytecode.rs`):** Tried extending `specialize_hot_closure_chain` past `exec_count == 256` so secondary scanners (`rx-kv`) passed to `cl-ppcre:scan` would also be specialized.
  - **What improved (steady-state microbenchmarks):** `kv: \w+= 10k` `5.37 →` **`4.79 ms` (−10.8%)**, `kv: \w+=[0-9]+ 10k` `4.42 →` **`4.23 ms` (−4.3%)**, cold ASDF `trivial-gray-streams` `6.9 ms` (`20.42×`).
  - **Why reverted:** `bench_realworld_libs_vs_sbcl.py` creates a fresh scanner pair inside the timed block. Widening the gate triggered `rx-kv` specialization compilation during the timed run, regressing `PPCRE-LOGS-10K` to `24.32 / 24.72 ms` (`1.63× / 1.72×` vs SBCL `14.89 / 14.40 ms`), `JSON-PARSE-2K` to `1.99 / 1.89 ms` (`1.58× / 1.64×`), and geomean `1.95× → 1.92×`. Restored cleanly to `366d50b` behavior (best overall: **`1.95×` geomean**, **`JSON-PARSE-2K` `1.86 ms` / `1.74×`**, **`PPCRE-LOGS-10K` `23.94 ms` / `1.65×`**; lowest raw `PPCRE-LOGS-10K` remains `7a3eb42` at **`23.72 ms` / `1.64×`**).
  - **Lesson:** For multi-scanner workloads where `create-scanner` is inside the timed block, any per-scanner specialization must either be amortized over far more calls (higher gate, e.g. `>= 10_000`) or track a **per-closure** call counter instead of the shared `cl-ppcre:scan` chunk counter.
  - **Restored state confirmation (`ff6db47` = `366d50b` behavior, unthrottled vs SBCL 2.6.9):** `make check` zero warnings, `make test-ansi` `150/150` (`0.45s`), **`PPCRE-LOGS-10K` `23.59 ms` (`1.64×` slower vs `14.42 ms` — new all-time low ms!)**, **`JSON-PARSE-2K` `1.84 ms` (`1.73×` faster vs `3.18 ms` — new all-time low ms!)**, `FLEXI-UTF8-5K` `0.96 ms` (`11.95×` faster), `ALEXANDRIA-CSV-5K` `2.52 ms` (`1.23×` faster), **real-world geomean `1.98×` vs SBCL (new all-time record!)**.
- **Full Paul Dietz `ansi-test` (`030263a`, `3006e68`, `228bcc0`) + SBCL `2.7.0` upgrade:** Fixed all 9 regressions caught by running the full upstream suite (`712/712` files OK, `0` crashes, `0` file errors, `0` timeouts, **`21,932 / 21,934` (`99.99%`)**, `22/24` chapters at `100.0%`, `39.9s`). Upgraded Homebrew SBCL `2.6.9 → 2.7.0` (23–32% faster cold ASDF compile+load; steady-state `PPCRE-LOGS-10K` `14.41–14.48 ms`).
- **Inline 8-byte word `StrEq2` + 8-byte SWAR `Position2` (`arm64.rs`):** Added `enc::bic_reg`, `enc::rbit`, `enc::clz`, 8-byte word compare loop for heap ASCII `JitOp::StrEq2`, and 8-byte SWAR scan + byte tail for heap ASCII `emit_position2`.
  - `make check` zero warnings, `make test-ansi` `150/150` (`0.42s`), Paul Dietz `strings` + `sequences` `57/57` files OK (**`3,796/3,796`, `100.0%`** in `3.8s`).
  - `bench_common_fns.lisp`: **`100k string=`** `2.03 →` **`0.69 ms` (`2.94×` faster, −66.0%!)**; **`100k position/str`** `1.59 →` **`0.44 ms` (`3.61×` faster, −72.3%!)**.
  - `bench_realworld_libs_vs_sbcl.py` (**vs SBCL 2.7.0**, median of 3): **`PPCRE-LOGS-10K` `23.97 ms` (`1.66×` slower vs `14.41 ms`)**, **`FLEXI-UTF8-5K` `0.97 ms` (`11.42×` faster)**, **`ALEXANDRIA-CSV-5K` `2.51 ms` (`1.21×` faster)**, **`JSON-PARSE-2K` `1.84 ms` (`1.74×` faster)**, **geomean `1.95×` vs SBCL 2.7.0**.
- **Preloaded `emit_member2` (+ odd-fixnum tag-check fix) + power-of-2 `Mod2`/`Floor2` (`arm64.rs`):**
  - Fixed latent bug in `emit_member2` where `(key & 0xf) == 8` matched **every odd fixnum** (e.g., `75` → `0x258`), forcing 100% of odd-fixnum `MEMBER` calls to `FALLBACK_MEMBER2` (`246 ns/call`). Now matches `emit_assoc` (`(key & 7) == 7 || (key & 0xff) == 0x13`).
  - Upgraded `emit_member2` to preloaded nursery/old pointers + `emit_preloaded_cons_pair` + bottom-tested loop.
  - Added positive power-of-2 constant divisor fast paths for `JitOp::Mod2` (`and ((k-1)<<3)`) and `JitOp::Floor2` (`asr #m; and !7` + `and ((k-1)<<3)`), eliminating `sdiv` + `msub` + sign-fixup branches.
  - Verified: `make check` 0 warnings, `make test-ansi` `150/150` (`0.42s`), Paul Dietz `numbers` **`91/91` (`1,444/1,444`, `100.0%`)**, `cons` **`71/71` (`1,882/1,882`, `100.0%`)**.
  - `bench_control_and_fns.lisp` (**vs SBCL 2.7.0**): **`10k member (100)`** `2.48 →` **`0.71 ms` (`3.49×` faster, now beats SBCL `0.75 ms`!)**; **`1M mod pow2 (64)`** `1.35 →` **`0.56 ms` (`2.41×` faster, `3.54×` faster than SBCL `1.98 ms`!)**; **`1M floor (64)`** `1.33 →` **`0.83 ms` (`1.60×` faster, `2.35×` faster than SBCL `1.95 ms`!)**; **`1M schar (mod 64)`** `1.61 →` **`1.16 ms` (−28.0%!)**.
  - `bench_realworld_libs_vs_sbcl.py` (**vs SBCL 2.7.0**): `PPCRE-LOGS-10K` **`23.76 ms`** (`1.66×` slower vs `14.36 ms`), `FLEXI-UTF8-5K` **`0.96 ms`** (`11.38×` faster), `ALEXANDRIA-CSV-5K` **`2.58 ms`** (`1.20×` faster), `JSON-PARSE-2K` **`1.86 ms`** (`1.74×` faster), **geomean `1.95×` vs SBCL 2.7.0**.
- **Hoist loop-invariant `Schar` strings across arithmetic indices & `FlatUpval`/`Upval` (`arm64.rs`):** Extended `hoisted_schar_pcs` to match binary arithmetic index expressions (`Logand2`, `Mod2`, `Rem2`, `Logior2`, `Add2`, `Sub2`) and added `HoistedStrSrc::FlatUpval(u16)` + `HoistedStrSrc::Upval(u16)` (guarded against `SetUpval`/`SetCellLocal`/`AddConstUpval` and inner branch targets).
  - Verified: `make check` 0 warnings, `make test-ansi` `150/150` (`0.42s`), Paul Dietz `strings` + `sequences` **`57/57` (`3,796/3,796`, `100.0%`)**.
  - `bench_control_and_fns.lisp`: **`1M schar (logand)`** `1.07 →` **`0.89 ms` (−16.8%)**; **`1M schar (mod 64)`** `1.16 →` **`1.00 ms`** (**−37.9%** from `1.61 ms`!); **`bench_common_fns.lisp` `1M schar + char=`** `1.14 →` **`0.98 ms`** (broke `1.00 ms`, **−39.1%** from `1.61 ms`!).
  - `bench_realworld_libs_vs_sbcl.py` (**vs SBCL 2.7.0**): `PPCRE-LOGS-10K` `24.19 ms` (`1.69×` slower vs `14.34 ms`), `FLEXI-UTF8-5K` **`0.95 ms`** (`11.69×` faster), `ALEXANDRIA-CSV-5K` **`2.53 ms`** (`1.22×` faster), `JSON-PARSE-2K` `1.93 ms` (`1.62×` faster), **geomean `1.93×` vs SBCL 2.7.0**.
  - **Reverted — Merge `entry == NIL` check into non-cons cold path in `emit_assoc`:** Regressed `10k assoc (100)` (`0.95 → 1.77 ms`). Reverted cleanly.
- **Single-pass forward tail-append `ListHofKind::Mapcar` (`bytecode.rs`):** Replaced `cons` + 2nd-pass `nreverse` (serial pointer-chase costing `2.08 ms` / 40% of runtime) with single-pass forward tail-append via `(setf (cdr tail) new)` (`JitOp::SetCdr`), preserving ANSI dotted-list `TYPE-ERROR`. (Note: `(rplacd tail new)` was `24.25 ms` host_call vs `3.16 ms` inline `JitOp::SetCdr`.)
  - Verified: `make check` 0 warnings, `make test-ansi` `150/150` (`0.42s`), Paul Dietz `cons` + `data-and-control-flow` **`147/147` (`3,310/3,310`, `100.0%`)**.
  - `bench_common_fns.lisp`: **`1k mapcar (1000)`** `5.25 →` **`3.03 ms` (`1.73×` faster, −42.3% — virtually tied with SBCL 2.7.0 `2.93 ms`!)**.
  - `bench_realworld_libs_vs_sbcl.py` (**vs SBCL 2.7.0**): **`ALEXANDRIA-CSV-5K` `2.46 ms` (`1.24×` faster vs `3.05 ms` — NEW ALL-TIME RECORD!)**, `PPCRE-LOGS-10K` `24.17 ms` (`1.68×` slower vs `14.41 ms`), `FLEXI-UTF8-5K` **`0.97 ms`** (`11.40×` faster), `JSON-PARSE-2K` **`1.93 ms`** (`1.67×` faster), **geomean `1.94×` vs SBCL 2.7.0**.
- **Old-gen `emit_set_cons_field` fast path + inline `RPLACA`/`RPLACD` lowering (`arm64.rs`, `bytecode.rs`):**
  - Previously `emit_set_cons_field` only handled nursery conses (`0x11`) and bailed to a host call on every old-gen cons (`0x01`), even though `ConsArena::remembered_set` only tracks `old -> nursery cons` edges. Now stores directly into `old[idx]` whenever `(r_new & 0x1f) != 0x11` (bounds-checked against `old_len`).
  - Lowered `RPLACA` and `RPLACD` directly to `Op::Dup; <val>; Op::SetCar|Op::SetCdr; Op::Pop`, preserving exact evaluation order, return value (`cons`), and `TYPE-ERROR`.
  - Verified: `make check` 0 warnings, `make test-ansi` `150/150` (`0.42s`), Paul Dietz `cons` **`71/71` (`1,882/1,882`, `100.0%`)**.
  - JIT-compiled `bench_rplaca.lisp`: **`1M rplaca` `0.89 ms`**, **`1M rplacd` `0.89 ms`**, **`1M setf-car` `0.89 ms`** (was `24+ ms` via host call), **`1k remove-if evenp` `2.50 ms`** (**`1.53×` faster than SBCL 2.7.0 `3.83 ms`**).
  - `bench_realworld_libs_vs_sbcl.py` (**vs SBCL 2.7.0**): `PPCRE-LOGS-10K` **`23.90 ms`** (`1.69×` slower vs `14.12 ms`), `FLEXI-UTF8-5K` **`0.97 ms`** (`11.42×` faster), `ALEXANDRIA-CSV-5K` **`2.54 ms`** (`1.21×` faster), `JSON-PARSE-2K` **`1.91 ms`** (`1.67×` faster), **geomean `1.92×` vs SBCL 2.7.0**.
- **Inline `CHAR-EQUAL`, `EQUAL` (EQ + 8-byte word ASCII string), and preloaded `emit_last1` (`native.rs`, `bytecode.rs`, `arm64.rs`):**
  - Added `char_equal_id` and `equal_id` to `FastBuiltinIds`.
  - Inlined 2-arg `CHAR-EQUAL` with branchless ASCII case-fold (`'A'..='Z' -> 'a'..='z'`) + `peek_fused_bool_branch`.
  - Inlined 2-arg `EQUAL` with `eq` fast path + 8-byte word heap-ASCII string compare + `peek_fused_bool_branch`.
  - Upgraded `emit_last1` to preloaded nursery/old pointers + `emit_preloaded_cons_field`.
  - Verified: `make check` 0 warnings, `make test-ansi` `150/150` (`0.43s`), Paul Dietz `characters` + `cons` + `data-and-control-flow` **`150/150` (`3,569/3,569`, `100.0%`)**.
  - `bench_more_fns.lisp` (**vs SBCL 2.7.0**): **`10. 1M char-equal`** `25.45 →` **`1.28 ms` (`19.9×` faster, −95.0%, `1.73×` faster than SBCL `2.21 ms`!)**; **`14. 100k equal (str)`** `4.94 →` **`0.62 ms` (`8.0×` faster, −87.5%!)**.
  - `bench_realworld_libs_vs_sbcl.py` (**vs SBCL 2.7.0**): `PPCRE-LOGS-10K` **`24.00 ms`** (`1.66×` slower vs `14.45 ms`), `FLEXI-UTF8-5K` **`0.95 ms`** (`11.74×` faster), `ALEXANDRIA-CSV-5K` **`2.51 ms`** (`1.20×` faster), `JSON-PARSE-2K` **`1.88 ms`** (`1.68×` faster), **geomean `1.94×` vs SBCL 2.7.0**.
- **Inline 2-arg `FIND` (preloaded nursery/old list scan) (`native.rs`, `bytecode.rs`, `arm64.rs`):**
  - Added `find_id` to `FastBuiltinIds` and an inline ARM64 preloaded nursery/old cons scan matching `emit_member2`'s safe heap-number bail (`(key & 7) == 7 || (key & 0xff) == 0x13`), returning `car` on match or `NIL` at end; vectors/strings/improper lists fall back cleanly.
  - Verified: `make check` 0 warnings, `make test-ansi` `150/150` (`0.43s`), Paul Dietz `sequences` **`39/39` (`3,287/3,287`, `100.0%`)**.
  - `bench_more_fns.lisp`: **`1. 10k find (list 75)`** `3.44 →` **`1.51 ms` (`2.28×` faster, −56.1%!)**.
  - `bench_realworld_libs_vs_sbcl.py` (**vs SBCL 2.7.0**): `PPCRE-LOGS-10K` **`23.95 ms`** (`1.66×` slower vs `14.45 ms`), `FLEXI-UTF8-5K` **`0.97 ms`** (`11.52×` faster), `ALEXANDRIA-CSV-5K` **`2.56 ms`** (`1.21×` faster), `JSON-PARSE-2K` **`1.90 ms`** (`1.68×` faster), **geomean `1.94×` vs SBCL 2.7.0**.
  - *(Skipped inlining `VECTOR-PUSH-EXTEND` because `jit_vec_fps` is a read-only snapshot mirror of `vector_meta.fill_pointer` and isn't flushed back on JIT exit.)*
- **Compile-time `(apply fn ... (list ...))` / `(quote (...))` / `nil` → `Op::CallIndirect(n)` (`bytecode.rs`):**
  - Added `#[inline(never)] fn try_compile_apply_direct` (guarded against `FLET`/`LABELS` shadowing of both `APPLY` and `LIST`, total argc `<= 32`), eliminating temporary cons-list allocation and `CALL_BUILTIN` `APPLY`.
  - *(Also measured `CAR` vs SBCL 2.7.0: RUCL is already **`2.75×–2.94×` faster** — `old-gen` **`0.93 ms`** vs `2.73 ms`, `nursery` **`0.79 ms`** vs `2.17 ms`.)*
  - Verified: `make check` 0 warnings, `make test-ansi` `150/150` (`0.41s`), Paul Dietz `data-and-control-flow` **`76/76` (`1,428/1,428`, `100.0%`)**.
  - `bench_more_fns.lisp`: **`15. 100k apply 2-arg`** `5.63 →` **`0.28 ms` (`20.1×` faster, −95.0% — right next to SBCL 2.7.0 `0.20 ms`!)**.
  - `bench_realworld_libs_vs_sbcl.py` (**vs SBCL 2.7.0**): `PPCRE-LOGS-10K` `24.51 ms` (`1.70×` slower vs `14.45 ms`), `FLEXI-UTF8-5K` **`0.94 ms`** (`11.70×` faster), `ALEXANDRIA-CSV-5K` **`2.54 ms`** (`1.22×` faster), `JSON-PARSE-2K` **`1.88 ms`** (`1.71×` faster), **geomean `1.95×` vs SBCL 2.7.0**.
- **`CallIndirect` `closure_descs_len` bounds-check elision (`2ceae79`):** Pushed unmodified `PPCRE-LOGS-10K` to **`36.24 ms` vs SBCL `14.49 ms` (`2.50×`, new all-time best ratio)** and `ALEXANDRIA-CSV-5K` to **`2.79 ms` (`1.09×` faster, new best)**.
- **`RUCL-REGEX:MATCH-P` (10K HTTP logs):** `9.53 ms` → **`2.69 ms`** (**`3.54×` faster**).
- **Deferred (not attempted as quick patches):**
  - **Dynamic Trace JIT across `CallIndirect` hops:** Full LuaJIT/PyPy-style trace recording with side-exit register snapshotting is a multi-week subsystem beyond an isolated patch.
  - **Flat continuation-loop dispatch for `cl-ppcre`:** Requires rewriting Quicklisp `cl-ppcre`'s continuation-passing closure shape, conflicting with keeping unmodified Quicklisp benchmarks honest.

---

## 4. Key Engineering Lessons

1. **Profile before optimizing.** `RUCL_PROFILE_HOST_CALLS=1` immediately exposed that:
   - `PPCRE-LOGS-10K` has **zero I/O** — 100% CPU inside `cl-ppcre`'s scanner closure chain.
   - `ALEXANDRIA-CSV-5K` spent 100% of `host_call` time in just 4 builtins (`SPLIT-SEQUENCE`, `%MAPHASH-COLLECT-VALUES`, `ALIST-HASH-TABLE`, `FLATTEN`).
   - `JSON-PARSE-2K`'s bottleneck was `PARSE-INTEGER :start :end` and `MAKE-HASH-TABLE` taking full `host_call` syncs (fixing both flipped it to **`2.64–2.70 ms`, `1.17×–1.18×` faster than SBCL**).
2. **Stale `.fasl` files can silently hide compiler wins.** Always check `find /tmp/rucl-eval/quicklisp-src -name "*.fasl"` after compiler passes, and ensure optimizations are either serialized or recomputed on `.fasl` load (`fasl.rs`).
3. **Keep all 9 callee-saved registers (`x19..x27`) in the register allocator.** On Apple Silicon M-series, 1-instruction L1-load peepholes are largely absorbed by the wide OoO core, whereas losing even 1 callee-saved register causes real stack-spill regressions.
4. **Control-flow & boundary cuts beat instruction peepholes.** The biggest wins in this series came from:
   - Removing `Value::UNBOUND` padding + **`TailCallIndirect` (`BR x15`)**: **`−2.03 ms`**
   - Checking `0x005` capturing closures first in `CallIndirect`: **`−1.44 ms`**
   - Removing `host_call` syncs on `MAKE-HASH-TABLE`, `PARSE-INTEGER :start :end`, `SPLIT-SEQUENCE`, `ALIST-HASH-TABLE`: **`−0.5 to −1.1 ms`** each.

---

## 5. Worthwhile Next Structural Ideas (Not Micro-Peepholes)

1. **Cloned-chunk closure-chain inlining** (fixed version of `perf/closure-graph-pe`): clone a dedicated `bc_idx` per specialized closure (never clear `jit_entries[shared_bc_idx]`) and fold captured closure callees (`(funcall next-fn pos)` → direct `bl`/`br` or inlined body).
2. **Multi-length inline `MAKE-ARRAY` pool:** bucket by exact `len` (`0..=16`) with small lazy refills (`4–8`) so `len = 7` (`rx-line`) and `len = 2` (`rx-kv`) never evict each other.
3. **Inline small-vector storage / `cache_vec` hoisting:** hoist `(data_ptr, len, kind)` of loop-invariant vectors (`lines`, `*string*`, `*reg-starts*`, `*reg-ends*`) across loops (idea from `~/projects/claude/rucl` `codegen.rs:630, 1500`).
