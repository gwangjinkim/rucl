# Zero-Copy CoW String Slices (`docs/cow-string-slices.md`)

**Branch:** `perf/cow-string-slices` (branched from `perf/realworld-quicklisp-and-jit-opts` @ `cb0a6e9`)

## Goal
Eliminate eager byte-copying and OS `String` allocations on read-only string slices (`SUBSEQ`, regex captures, parser slices) while preserving:
- 100% ANSI Common Lisp mutability semantics (`(setf (char s i) ...)` / `(setf (schar s i) ...)` / `nreverse` / `vector-push`).
- `#![forbid(unsafe_code)]` outside `rucl-jit`.
- **Zero struct bloat** on `SpecializedVector` (stays exactly **32 bytes**).
- Clean, independently revertible commits.

## Representation
```rust
pub enum SpecializedVector {
    General(Vec<Value>),
    String(String),
    StringSlice {
        base: Arc<str>,
        start: u32,
        len: u32,
    },
    ...
}
```
- `Arc<str>` (16 bytes) + `start: u32` (4 bytes) + `len: u32` (4 bytes) = **24 bytes**, matching `String` and `Vec<T>` exactly.
- `Heap` remains `Send + Sync`.
- **Sharing:** When slicing an existing `SpecializedVector::String(s)`, we promote `s` in place to `StringSlice { base: Arc::from(s.as_str()), start: 0, len }` and return a second `StringSlice` pointing to the same `Arc<str>` with updated `(start, len)`.
- **Slicing a `StringSlice`:** `Arc::clone(&base)` with `start + b_start`, `len = b_end - b_start` — O(1), zero byte copy, zero nested slice chains!
- **Copy-on-Write on mutation:** Calling `materialize_string_mut(idx)` converts `StringSlice { base, start, len }` into `String(base[start..start+len].to_owned())` so mutations never affect any other live slice sharing `base`.
- **Owned-string fast path:** Strings created fresh (`format`, string streams, etc.) stay `SpecializedVector::String(String)` with zero enum overhead on appends.

## Verification Gates
1. `make check` — zero clippy warnings.
2. CoW regression tests — mutating a slice does not affect its parent; mutating a parent does not affect a slice; slicing a slice works accurately; non-ASCII UTF-8 boundaries are preserved.
3. `make test-ansi` — 150/150 passing.
4. `python3 scripts/bench_realworld_libs_vs_sbcl.py`, `./scripts/bench_vs_sbcl.sh`, `./scripts/bench_steady_state_vs_sbcl.sh`.

## JIT Descriptor Support (`KIND_ASCII_STR_RO`)
Initially, `JitVecDesc::from_sv` returned `KIND_INELIGIBLE` (`0`) for `SpecializedVector::StringSlice`, which forced every read-only JIT operation (`SCHAR`, `CHAR`, `POSITION`, `SUBSEQ`, 1-arg `PARSE-INTEGER`) on both promoted `>= 24`-byte parent strings and child slices back to `host_call`s. That caused a sharp regression:
- `PPCRE-LOGS-10K`: `47.93 ms` → `86.46 ms`
- `JSON-PARSE-2K`: `2.90 ms` → `15.34 ms`

Adding `JitVecDesc::KIND_ASCII_STR_RO = 6` in `crates/rucl-jit/src/native.rs` and accepting both `KIND_ASCII_STR` (`2`) and `KIND_ASCII_STR_RO` (`6`) in the read-only ARM64 fast paths (`emit_position2`, `emit_subseq_short`, `emit_aref`/`emit_schar`, and 1-arg `PARSE-INTEGER`) while keeping `emit_set_elem` strictly on `KIND_ASCII_STR` (`2`) eliminates the fallback while guaranteeing that writes still fall back to `host_op::SET_ELEM` → CoW materialization.

## Measured Results (vs SBCL 2.6.9)
| Benchmark | `cb0a6e9` (baseline) | With `StringSlice` + `KIND_INELIGIBLE` | With `StringSlice` + `KIND_ASCII_STR_RO` | SBCL 2.6.9 | Ratio |
| :--- | ---: | ---: | ---: | ---: | :--- |
| `PPCRE-LOGS-10K` | `47.93 ms` | `86.46 ms` | **`47.24 ms`** | `14.47 ms` | *3.26× slower* |
| `FLEXI-UTF8-5K` | `1.05 ms` | `0.94 ms` | **`0.98 ms`** | `11.34 ms` | **`11.59× faster`** |
| `ALEXANDRIA-CSV-5K` | `4.14 ms` | `4.17 ms` | **`4.31 ms`** | `3.04 ms` | *1.42× slower* |
| `JSON-PARSE-2K` | `2.90 ms` | `15.34 ms` | **`2.98 ms`** | `3.12 ms` | **`1.04× faster`** |
| Real-world geomean | `1.28×` | `0.74×` | **`1.27×`** | — | 4/4 checksums match |
| Steady-state geomean (8/8 wins) | `2.97×` | `3.04×` | **`3.03×`** | — | 8/8 checksums match |

## Commit Plan (Rerollable)
1. `docs: add CoW string slice design spec` (`f6ec137`)
2. `feat(core,jit,vm): add SpecializedVector::StringSlice variant and CoW helpers` (`5e20f4f`)
3. `perf(arena,jit): emit zero-copy CoW StringSlice in alloc_subseq_str with KIND_ASCII_STR_RO`
