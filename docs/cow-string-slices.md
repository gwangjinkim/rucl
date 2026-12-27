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

## Commit Plan (Rerollable)
1. `docs: add CoW string slice design spec`
2. `feat(core,jit,vm): add SpecializedVector::StringSlice variant and CoW helpers`
3. `perf(arena): emit zero-copy CoW StringSlice in alloc_subseq_str`
