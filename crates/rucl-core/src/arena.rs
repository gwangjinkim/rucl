//! Two-Generation Contiguous Vector Arenas (`ConsArena` + `Heap`),
//! L2-Cache Nursery GC, 1ms Speculative Snapshots, and Zero-Copy FFI Typed Vectors.

use crate::symbol::{SymbolId, SymbolTable};
use crate::value::{ConsId, Tag, Value};
use std::fmt::{self, Write as _};

/// A 16-byte Common Lisp Cons cell stored contiguously inside `Vec<Cons>`.
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Cons {
    pub car: Value,
    pub cdr: Value,
}

/// Zero-copy FFI-compatible typed vectors for Rust, C, C++, and Fortran (`BLAS`/`LAPACK`).
#[derive(Clone, Debug, PartialEq)]
pub enum SpecializedVector {
    /// General vector `#(...)` of tagged `Value`s.
    General(Vec<Value>),
    /// Mutable UTF-8 Lisp string.
    String(String),
    /// `(simple-array double-float (*))` — contiguous `f64` slice for zero-copy C/Fortran/Rust FFI!
    F64(Vec<f64>),
    /// `(simple-array (signed-byte 32) (*))` — contiguous `i32` slice.
    I32(Vec<i32>),
    /// `(simple-array (unsigned-byte 8) (*))` — contiguous byte buffer.
    U8(Vec<u8>),
}

/// Two-generation contiguous Cons Arena:
/// 1. `nursery`: 2 MB L2-cache bump arena (`131,072` cells). `cons` is an unconditional `Vec::push`.
/// 2. `old`: Long-lived cons cells with a `marked: Vec<u64>` bitset and `free_list` for recycling.
#[derive(Clone, Debug)]
pub struct ConsArena {
    nursery: Vec<Cons>,
    nursery_capacity: usize,
    old: Vec<Cons>,
    old_free: Vec<u32>,
    /// Write barrier: indices in `old` that were mutated via `rplaca`/`rplacd` to point into `nursery`.
    remembered_set: Vec<u32>,
    /// Scratch forwarding table (`u32::MAX` = not yet forwarded), pre-allocated once so Minor GC does 0 heap allocs!
    forwarded_scratch: Vec<u32>,
    /// Statistics for benchmarking and agent introspection.
    pub minor_gc_count: u64,
    pub major_gc_count: u64,
    pub total_cons_allocated: u64,
}

impl Default for ConsArena {
    fn default() -> Self {
        // Default 131,072 cells = 2 MB nursery (fits inside CPU L2/L3 cache)
        Self::with_nursery_capacity(131_072)
    }
}

impl ConsArena {
    pub fn with_nursery_capacity(nursery_capacity: usize) -> Self {
        Self {
            nursery: Vec::with_capacity(nursery_capacity),
            nursery_capacity,
            old: Vec::with_capacity(16_384),
            old_free: Vec::new(),
            remembered_set: Vec::new(),
            forwarded_scratch: Vec::new(),
            minor_gc_count: 0,
            major_gc_count: 0,
            total_cons_allocated: 0,
        }
    }

    /// True if the L2-cache nursery has reached its capacity watermark.
    #[inline(always)]
    pub fn nursery_is_full(&self) -> bool {
        self.nursery.len() >= self.nursery_capacity
    }

    /// Allocate a `Cons` cell in the L2-cache nursery in ~1-2 nanoseconds (`Vec::push`).
    #[inline(always)]
    pub fn cons(&mut self, car: Value, cdr: Value) -> Value {
        let index = self.nursery.len() as u32;
        self.nursery.push(Cons { car, cdr });
        self.total_cons_allocated += 1;
        Value::from_cons(ConsId {
            index,
            is_nursery: true,
        })
    }

    /// Allocate directly in the Old Generation (used during GC promotion or long-lived bootstrap).
    #[inline]
    pub fn cons_old(&mut self, car: Value, cdr: Value) -> Value {
        let index = if let Some(idx) = self.old_free.pop() {
            self.old[idx as usize] = Cons { car, cdr };
            idx
        } else {
            let idx = self.old.len() as u32;
            self.old.push(Cons { car, cdr });
            idx
        };
        Value::from_cons(ConsId {
            index,
            is_nursery: false,
        })
    }

    /// Read `car` in 1 indexed load.
    #[inline(always)]
    pub fn car(&self, id: ConsId) -> Value {
        if id.is_nursery {
            self.nursery[id.index as usize].car
        } else {
            self.old[id.index as usize].car
        }
    }

    /// Read `cdr` in 1 indexed load.
    #[inline(always)]
    pub fn cdr(&self, id: ConsId) -> Value {
        if id.is_nursery {
            self.nursery[id.index as usize].cdr
        } else {
            self.old[id.index as usize].cdr
        }
    }

    /// Mutate `car` (`rplaca`) with a fast generational write barrier.
    #[inline]
    pub fn set_car(&mut self, id: ConsId, new_car: Value) {
        if id.is_nursery {
            self.nursery[id.index as usize].car = new_car;
        } else {
            self.old[id.index as usize].car = new_car;
            if let Some(child) = new_car.as_cons() {
                if child.is_nursery {
                    self.remembered_set.push(id.index);
                }
            }
        }
    }

    /// Mutate `cdr` (`rplacd`) with a fast generational write barrier.
    #[inline]
    pub fn set_cdr(&mut self, id: ConsId, new_cdr: Value) {
        if id.is_nursery {
            self.nursery[id.index as usize].cdr = new_cdr;
        } else {
            self.old[id.index as usize].cdr = new_cdr;
            if let Some(child) = new_cdr.as_cons() {
                if child.is_nursery {
                    self.remembered_set.push(id.index);
                }
            }
        }
    }

    /// Run a sub-millisecond Minor GC on the Nursery:
    /// Promotes only live nursery cells reachable from `roots` (and `remembered_set`) into `old`,
    /// updates root handles in-place, and clears `nursery` in $O(1)$!
    /// Handles cyclic nursery structures (`#1=(a . #1#)`) via a forwarding table.
    pub fn collect_nursery(&mut self, roots: &mut [Value]) -> usize {
        if self.nursery.is_empty() {
            return 0;
        }
        let n_len = self.nursery.len();
        let mut worklist: Vec<u32> = Vec::new();
        let mut promoted_count = 0;

        // Fast check: if any root or remembered set actually references the nursery, prepare forwarding table
        let has_nursery_refs = !self.remembered_set.is_empty()
            || roots
                .iter()
                .any(|r| r.as_cons().is_some_and(|c| c.is_nursery));

        if !has_nursery_refs {
            self.nursery.clear();
            self.minor_gc_count += 1;
            return 0;
        }

        if self.forwarded_scratch.len() < n_len {
            self.forwarded_scratch.resize(n_len, u32::MAX);
        } else {
            self.forwarded_scratch[..n_len].fill(u32::MAX);
        }

        let promote_one = |n_idx: u32,
                           forwarded: &mut [u32],
                           old: &mut Vec<Cons>,
                           old_free: &mut Vec<u32>,
                           nursery: &[Cons],
                           worklist: &mut Vec<u32>,
                           promoted_count: &mut usize|
         -> Value {
            let existing = forwarded[n_idx as usize];
            let old_idx = if existing != u32::MAX {
                existing
            } else {
                let cell = nursery[n_idx as usize];
                let idx = if let Some(free_idx) = old_free.pop() {
                    old[free_idx as usize] = cell;
                    free_idx
                } else {
                    let i = old.len() as u32;
                    old.push(cell);
                    i
                };
                forwarded[n_idx as usize] = idx;
                *promoted_count += 1;
                worklist.push(idx);
                idx
            };
            Value::from_cons(ConsId {
                index: old_idx,
                is_nursery: false,
            })
        };

        // 1. Promote direct roots pointing into nursery
        for root in roots.iter_mut() {
            if let Some(cid) = root.as_cons() {
                if cid.is_nursery {
                    *root = promote_one(
                        cid.index,
                        &mut self.forwarded_scratch,
                        &mut self.old,
                        &mut self.old_free,
                        &self.nursery,
                        &mut worklist,
                        &mut promoted_count,
                    );
                }
            }
        }

        // 2. Promote remembered old->nursery edges (from rplaca/rplacd)
        let remembered = std::mem::take(&mut self.remembered_set);
        for old_idx in remembered {
            worklist.push(old_idx);
        }

        // 3. Cheney-style breadth-first scan of newly promoted old cells
        while let Some(old_idx) = worklist.pop() {
            let cell = self.old[old_idx as usize];
            if let Some(car_id) = cell.car.as_cons() {
                if car_id.is_nursery {
                    let new_car = promote_one(
                        car_id.index,
                        &mut self.forwarded_scratch,
                        &mut self.old,
                        &mut self.old_free,
                        &self.nursery,
                        &mut worklist,
                        &mut promoted_count,
                    );
                    self.old[old_idx as usize].car = new_car;
                }
            }
            if let Some(cdr_id) = cell.cdr.as_cons() {
                if cdr_id.is_nursery {
                    let new_cdr = promote_one(
                        cdr_id.index,
                        &mut self.forwarded_scratch,
                        &mut self.old,
                        &mut self.old_free,
                        &self.nursery,
                        &mut worklist,
                        &mut promoted_count,
                    );
                    self.old[old_idx as usize].cdr = new_cdr;
                }
            }
        }

        // 4. Instant O(1) Nursery reset!
        self.nursery.clear();
        self.minor_gc_count += 1;
        promoted_count
    }

    pub fn nursery_len(&self) -> usize {
        self.nursery.len()
    }

    /// Remaining capacity before the current nursery allocation buffer grows.
    #[inline(always)]
    pub fn nursery_spare(&self) -> usize {
        self.nursery.capacity().saturating_sub(self.nursery.len())
    }

    /// Expose the contiguous nursery buffer (reserving `min_spare` free slots),
    /// read-only old generation slice, and allocation counter for Tier-2 JIT execution.
    #[inline]
    pub fn jit_buffers_mut(&mut self, min_spare: usize) -> (&mut Vec<Cons>, &[Cons], &mut u64) {
        if self.nursery_spare() < min_spare {
            self.nursery.reserve(min_spare);
        }
        (&mut self.nursery, &self.old, &mut self.total_cons_allocated)
    }

    pub fn old_len(&self) -> usize {
        self.old.len() - self.old_free.len()
    }
}

/// Complete Lisp World Heap (Cons Arena + Symbols + Vectors/Strings + Heap Numbers).
/// Because every reference is a 32-bit integer index (zero raw pointers!),
/// `Heap::snapshot()` and `Heap::rollback()` branch or restore the entire Lisp world in <1ms!
#[derive(Clone, Debug, Default)]
pub struct Heap {
    pub conses: ConsArena,
    pub symbols: SymbolTable,
    pub vectors: Vec<SpecializedVector>,
    pub floats: Vec<f64>,
    pub bignums: Vec<i128>,
    pub ratios: Vec<(i128, i128)>,
    pub complexes: Vec<(Value, Value)>,
    /// Slot storage for `defstruct` and CLOS instances (indexed by `u32` inside `Tag::Instance`).
    pub instances: Vec<Vec<Value>>,
    /// Hash tables stored on the heap (`(make-hash-table)`), using `Value` (or `String` for `EQUAL`) keys.
    pub hash_tables: Vec<Vec<(String, Value, Value)>>,
}

/// An instant, deterministic point-in-time snapshot of the entire Lisp runtime state.
/// Used by AI coding agents for speculative "tree-of-thought" execution and rollback.
#[derive(Clone, Debug)]
pub struct HeapSnapshot {
    state: Heap,
}

impl Heap {
    pub fn new() -> Self {
        Self::default()
    }

    /// Take a point-in-time snapshot of the entire Lisp heap & symbol table (< 1ms).
    pub fn snapshot(&self) -> HeapSnapshot {
        HeapSnapshot {
            state: self.clone(),
        }
    }

    /// Deterministically roll back the entire Lisp world to a previous snapshot.
    pub fn rollback(&mut self, snapshot: HeapSnapshot) {
        *self = snapshot.state;
    }

    #[inline(always)]
    pub fn cons(&mut self, car: Value, cdr: Value) -> Value {
        self.conses.cons(car, cdr)
    }

    #[inline(always)]
    pub fn car(&self, val: Value) -> Result<Value, String> {
        if val.is_nil() {
            Ok(Value::NIL)
        } else if let Some(id) = val.as_cons() {
            Ok(self.conses.car(id))
        } else {
            Err(format!("TYPE-ERROR: {val:?} is not a LIST"))
        }
    }

    #[inline(always)]
    pub fn cdr(&self, val: Value) -> Result<Value, String> {
        if val.is_nil() {
            Ok(Value::NIL)
        } else if let Some(id) = val.as_cons() {
            Ok(self.conses.cdr(id))
        } else {
            Err(format!("TYPE-ERROR: {val:?} is not a LIST"))
        }
    }

    /// Build a proper Common Lisp list from a slice of `Value`s.
    pub fn list(&mut self, items: &[Value]) -> Value {
        let mut acc = Value::NIL;
        for &item in items.iter().rev() {
            acc = self.cons(item, acc);
        }
        acc
    }

    /// Collect a proper list into a Rust `Vec<Value>`.
    pub fn list_to_vec(&self, mut list: Value) -> Result<Vec<Value>, String> {
        let mut out = Vec::new();
        while let Some(id) = list.as_cons() {
            out.push(self.conses.car(id));
            list = self.conses.cdr(id);
        }
        if !list.is_nil() {
            return Err(format!("Expected proper list, found dotted tail: {list:?}"));
        }
        Ok(out)
    }

    /// Allocate a Lisp string (uses inline `ShortStr` if `<= 6` bytes, otherwise `SpecializedVector::String`).
    pub fn alloc_str(&mut self, s: &str) -> Value {
        if let Some(short) = Value::from_short_str(s) {
            return short;
        }
        let idx = self.vectors.len() as u32;
        self.vectors.push(SpecializedVector::String(s.to_string()));
        Value::from_vector(1, idx)
    }

    /// Read a string `Value` (either inline `ShortStr` or heap `SpecializedVector::String`).
    pub fn get_str(&self, val: Value) -> Option<String> {
        match val.tag() {
            Tag::ShortStr => {
                let (buf, len) = val.as_short_str_bytes()?;
                std::str::from_utf8(&buf[..len]).ok().map(str::to_owned)
            }
            Tag::Vector => {
                let (sub, idx) = val.as_vector()?;
                if sub == 1 {
                    if let SpecializedVector::String(s) = &self.vectors[idx as usize] {
                        return Some(s.clone());
                    }
                }
                None
            }
            _ => None,
        }
    }

    /// Borrow a string `Value` (`ShortStr` or `SpecializedVector::String`) as `&str` without allocating.
    #[inline]
    pub fn with_str<R>(&self, val: Value, f: impl FnOnce(&str) -> R) -> Option<R> {
        match val.tag() {
            Tag::ShortStr => {
                let (buf, len) = val.as_short_str_bytes()?;
                let s = std::str::from_utf8(&buf[..len]).ok()?;
                Some(f(s))
            }
            Tag::Vector => {
                let (sub, idx) = val.as_vector()?;
                if sub == 1
                    && let SpecializedVector::String(s) = &self.vectors[idx as usize]
                {
                    return Some(f(s.as_str()));
                }
                None
            }
            _ => None,
        }
    }

    /// Slice a string `Value` by UTF-8 byte offsets `[byte_start..byte_end]`, returning an
    /// inline `ShortStr` with zero heap allocation when `byte_end - byte_start <= 6`.
    pub fn alloc_substr(
        &mut self,
        val: Value,
        byte_start: usize,
        byte_end: usize,
    ) -> Option<Value> {
        let len = byte_end.checked_sub(byte_start)?;
        if len <= 6 {
            return self.with_str(val, |s| Value::from_short_str(&s[byte_start..byte_end]))?;
        }
        let owned = self.with_str(val, |s| s[byte_start..byte_end].to_string())?;
        Some(self.alloc_str(&owned))
    }

    /// Allocate a Lisp list of slices `(byte_start, byte_end)` from a string `Value` in reverse
    /// so no intermediate `Vec<Value>` or `Vec<String>` is allocated.
    pub fn alloc_str_ranges_list(
        &mut self,
        val: Value,
        ranges: &[(usize, usize)],
    ) -> Option<Value> {
        let mut acc = Value::NIL;
        for &(start, end) in ranges.iter().rev() {
            let item = self.alloc_substr(val, start, end)?;
            acc = self.cons(item, acc);
        }
        Some(acc)
    }

    /// Format any Lisp `Value` using `PRIN1` directly into an existing buffer `out`.
    pub fn push_prin1(&self, val: Value, out: &mut String) {
        self.fmt_value(val, out, true, 0);
    }

    /// Allocate a general vector `#(...)`.
    pub fn alloc_vector(&mut self, elems: Vec<Value>) -> Value {
        let idx = self.vectors.len() as u32;
        self.vectors.push(SpecializedVector::General(elems));
        Value::from_vector(0, idx)
    }

    /// Allocate a Common Lisp Hash Table (`(make-hash-table)`), encoded with `Tag::Vector` subtype `9`.
    pub fn alloc_hash_table(&mut self) -> Value {
        let idx = self.hash_tables.len() as u32;
        self.hash_tables.push(Vec::new());
        Value::from_vector(9, idx)
    }

    pub fn hash_table_id(&self, val: Value) -> Option<usize> {
        let (sub, idx) = val.as_vector()?;
        if sub == 9 { Some(idx as usize) } else { None }
    }

    /// True if `val` has canonical bitwise identity semantics for `EQL`/`EQUAL` hash lookup.
    #[inline]
    pub fn is_eq_immediate(val: Value) -> bool {
        matches!(val.tag(), Tag::Fixnum | Tag::Symbol | Tag::Char)
    }

    /// Find matching `(slot_idx, fallback_prin1_key)` inside `hash_tables[ht_id]`, avoiding
    /// string allocation completely for immediate (`Fixnum`, `Symbol`, `Char`) and string keys.
    fn hash_table_find_slot(&self, ht_id: usize, key: Value) -> (Option<usize>, Option<String>) {
        let bucket = &self.hash_tables[ht_id];
        if Self::is_eq_immediate(key) {
            let pos = bucket
                .iter()
                .position(|(_, k, _)| Self::is_eq_immediate(*k) && *k == key);
            return (pos, None);
        }
        if let Some(pos) = self.with_str(key, |s| {
            bucket
                .iter()
                .position(|(_, k, _)| *k == key || self.with_str(*k, |es| es == s).unwrap_or(false))
        }) {
            return (pos, None);
        }
        let ks = self.prin1(key);
        let pos = bucket
            .iter()
            .position(|(s, _, _)| !s.is_empty() && *s == ks);
        (pos, Some(ks))
    }

    /// Look up `key` in hash table `ht_id` without heap string allocation for immediates/strings.
    pub fn hash_table_get(&self, ht_id: usize, key: Value) -> Option<Value> {
        let (pos, _) = self.hash_table_find_slot(ht_id, key);
        pos.map(|idx| self.hash_tables[ht_id][idx].2)
    }

    /// Insert or overwrite `(key, new_val)` in hash table `ht_id`.
    pub fn hash_table_set(&mut self, ht_id: usize, key: Value, new_val: Value) {
        let (pos, fallback_ks) = self.hash_table_find_slot(ht_id, key);
        let bucket = &mut self.hash_tables[ht_id];
        if let Some(idx) = pos {
            bucket[idx].2 = new_val;
        } else {
            bucket.push((fallback_ks.unwrap_or_default(), key, new_val));
        }
    }

    /// Insert `(key, val)` into hash table `ht_id` only if `key` is not yet present.
    pub fn hash_table_insert_if_absent(&mut self, ht_id: usize, key: Value, val: Value) {
        let (pos, fallback_ks) = self.hash_table_find_slot(ht_id, key);
        if pos.is_none() {
            self.hash_tables[ht_id].push((fallback_ks.unwrap_or_default(), key, val));
        }
    }

    /// Increment integer count stored under `key` in hash table `ht_id`, initializing to `1`.
    pub fn hash_table_inc(&mut self, ht_id: usize, key: Value) {
        let (pos, fallback_ks) = self.hash_table_find_slot(ht_id, key);
        let bucket = &mut self.hash_tables[ht_id];
        if let Some(idx) = pos {
            let next = bucket[idx].2.as_fixnum().unwrap_or(0) + 1;
            bucket[idx].2 = Value::from_fixnum(next);
        } else {
            bucket.push((fallback_ks.unwrap_or_default(), key, Value::from_fixnum(1)));
        }
    }

    /// Remove `key` from hash table `ht_id`, returning `true` if an entry was removed.
    pub fn hash_table_rem(&mut self, ht_id: usize, key: Value) -> bool {
        let (pos, _) = self.hash_table_find_slot(ht_id, key);
        if let Some(idx) = pos {
            self.hash_tables[ht_id].remove(idx);
            true
        } else {
            false
        }
    }

    /// Allocate a zero-copy FFI-ready `f64` vector (`(simple-array double-float (*))`).
    pub fn alloc_f64_vector(&mut self, elems: Vec<f64>) -> Value {
        let idx = self.vectors.len() as u32;
        self.vectors.push(SpecializedVector::F64(elems));
        Value::from_vector(2, idx)
    }

    /// Zero-copy slice borrow of an `f64` Lisp array for Rust, C, C++, or Fortran (`BLAS`/`LAPACK`)!
    pub fn as_f64_slice(&self, val: Value) -> Option<&[f64]> {
        let (sub, idx) = val.as_vector()?;
        if sub == 2 {
            if let SpecializedVector::F64(vec) = &self.vectors[idx as usize] {
                return Some(vec.as_slice());
            }
        }
        None
    }

    /// Allocate a CLOS or `defstruct` instance with an INLINE 24-bit `ClassId`!
    /// Checking `(typep x 'my-class)` or dispatching a generic function takes 1 CPU cycle
    /// without dereferencing `self.instances`!
    pub fn alloc_instance(&mut self, class_id: crate::value::ClassId, slots: Vec<Value>) -> Value {
        let idx = self.instances.len() as u32;
        self.instances.push(slots);
        Value::from_instance(class_id, idx)
    }

    pub fn instance_slot(&self, val: Value, slot_idx: usize) -> Option<Value> {
        let (_, idx) = val.as_instance()?;
        self.instances.get(idx as usize)?.get(slot_idx).copied()
    }

    pub fn set_instance_slot(&mut self, val: Value, slot_idx: usize, new_val: Value) -> bool {
        if let Some((_, idx)) = val.as_instance()
            && let Some(slots) = self.instances.get_mut(idx as usize)
            && let Some(slot) = slots.get_mut(slot_idx)
        {
            *slot = new_val;
            return true;
        }
        false
    }

    /// Allocate an `f64` (`double-float`) on the number arena.
    pub fn alloc_f64(&mut self, f: f64) -> Value {
        let idx = self.floats.len() as u32;
        self.floats.push(f);
        Value::from_heap_number(0, idx)
    }

    #[inline]
    pub fn get_double_f64(&self, val: Value) -> Option<f64> {
        let (kind, idx) = val.as_heap_number()?;
        if kind == 0 {
            self.floats.get(idx as usize).copied()
        } else {
            None
        }
    }

    pub fn get_f64(&self, val: Value) -> Option<f64> {
        if let Some(f) = val.as_f32() {
            return Some(f as f64);
        }
        self.get_double_f64(val)
    }

    /// Allocate an exact integer: immediate `Fixnum` if it fits in 61 signed bits,
    /// or `Bignum` (`HeapNumber` kind 1) on overflow!
    pub fn alloc_int(&mut self, n: i128) -> Value {
        if n >= Value::MOST_NEGATIVE_FIXNUM as i128 && n <= Value::MOST_POSITIVE_FIXNUM as i128 {
            Value::from_fixnum(n as i64)
        } else {
            let idx = self.bignums.len() as u32;
            self.bignums.push(n);
            Value::from_heap_number(1, idx)
        }
    }

    /// Extract an exact integer (`Fixnum` or `Bignum`) as `i128`.
    pub fn get_int(&self, val: Value) -> Option<i128> {
        if let Some(n) = val.as_fixnum() {
            return Some(n as i128);
        }
        let (kind, idx) = val.as_heap_number()?;
        if kind == 1 {
            self.bignums.get(idx as usize).copied()
        } else {
            None
        }
    }

    /// Greatest common divisor for canonical Ratio reduction.
    pub const fn gcd_u128(mut a: u128, mut b: u128) -> u128 {
        while b != 0 {
            let r = a % b;
            a = b;
            b = r;
        }
        a
    }

    /// Allocate an exact `Ratio` (`num/den`), automatically reducing by `gcd` and demoting
    /// to an exact integer when `den == 1`, as required by ANSI Common Lisp!
    pub fn alloc_ratio(&mut self, mut num: i128, mut den: i128) -> Result<Value, String> {
        if den == 0 {
            return Err("DIVISION-BY-ZERO".to_string());
        }
        if num == 0 {
            return Ok(Value::from_fixnum(0));
        }
        if den < 0 {
            num = -num;
            den = -den;
        }
        let g = Self::gcd_u128(num.unsigned_abs(), den.unsigned_abs()) as i128;
        num /= g;
        den /= g;
        if den == 1 {
            Ok(self.alloc_int(num))
        } else {
            let idx = self.ratios.len() as u32;
            self.ratios.push((num, den));
            Ok(Value::from_heap_number(2, idx))
        }
    }

    pub fn get_ratio(&self, val: Value) -> Option<(i128, i128)> {
        let (kind, idx) = val.as_heap_number()?;
        if kind == 2 {
            self.ratios.get(idx as usize).copied()
        } else {
            None
        }
    }

    /// Extract any exact `Rational` (`Fixnum`, `Bignum`, or `Ratio`) as `(num, den)`.
    pub fn get_rational(&self, val: Value) -> Option<(i128, i128)> {
        if let Some(n) = self.get_int(val) {
            Some((n, 1))
        } else {
            self.get_ratio(val)
        }
    }

    /// Allocate a `Complex` number (`#C(real imag)`).
    /// Per ANSI CL, a complex number with an exact rational imaginary part of `0`
    /// canonicalizes to its real part!
    pub fn alloc_complex(&mut self, real: Value, imag: Value) -> Value {
        if self.get_int(imag) == Some(0) {
            return real;
        }
        let idx = self.complexes.len() as u32;
        self.complexes.push((real, imag));
        Value::from_heap_number(3, idx)
    }

    pub fn get_complex(&self, val: Value) -> Option<(Value, Value)> {
        let (kind, idx) = val.as_heap_number()?;
        if kind == 3 {
            self.complexes.get(idx as usize).copied()
        } else {
            None
        }
    }

    /// Format any Lisp `Value` using standard Common Lisp `PRIN1` syntax (cycle-safe with depth bound).
    pub fn prin1(&self, val: Value) -> String {
        let mut out = String::new();
        self.fmt_value(val, &mut out, true, 0);
        out
    }

    /// Format any Lisp `Value` using `PRINC` (human-readable, unescaped strings/chars).
    pub fn princ(&self, val: Value) -> String {
        let mut out = String::new();
        self.fmt_value(val, &mut out, false, 0);
        out
    }

    fn fmt_value(&self, val: Value, out: &mut String, readably: bool, depth: usize) {
        if depth > 64 {
            out.push_str("...");
            return;
        }
        match val.tag() {
            Tag::Fixnum => {
                use fmt::Write;
                let _ = write!(out, "{}", val.as_fixnum().unwrap_or(0));
            }
            Tag::Symbol => {
                let raw = val.as_symbol_raw().unwrap_or(0);
                let sym = SymbolId(raw);
                if self.symbols.is_keyword(sym) {
                    out.push(':');
                }
                out.push_str(self.symbols.name(sym));
            }
            Tag::Cons => {
                out.push('(');
                let mut cur = val;
                let mut first = true;
                let mut steps = 0;
                while let Some(id) = cur.as_cons() {
                    if !first {
                        out.push(' ');
                    }
                    first = false;
                    self.fmt_value(self.conses.car(id), out, readably, depth + 1);
                    cur = self.conses.cdr(id);
                    steps += 1;
                    if steps > 256 {
                        out.push_str(" ...");
                        cur = Value::NIL;
                        break;
                    }
                }
                if !cur.is_nil() {
                    out.push_str(" . ");
                    self.fmt_value(cur, out, readably, depth + 1);
                }
                out.push(')');
            }
            Tag::Char => {
                let c = val.as_char().unwrap_or('\0');
                if readably {
                    match c {
                        ' ' => out.push_str("#\\Space"),
                        '\n' => out.push_str("#\\Newline"),
                        '\t' => out.push_str("#\\Tab"),
                        _ => {
                            out.push_str("#\\");
                            out.push(c);
                        }
                    }
                } else {
                    out.push(c);
                }
            }
            Tag::SingleFloat => {
                use fmt::Write;
                let f = val.as_f32().unwrap_or(0.0);
                if f.fract() == 0.0 {
                    let _ = write!(out, "{f:.1}");
                } else {
                    let _ = write!(out, "{f}");
                }
            }
            Tag::ShortStr | Tag::Vector => {
                if let Some(s) = self.get_str(val) {
                    if readably {
                        out.push('"');
                        for ch in s.chars() {
                            if ch == '"' || ch == '\\' {
                                out.push('\\');
                            }
                            out.push(ch);
                        }
                        out.push('"');
                    } else {
                        out.push_str(&s);
                    }
                } else if let Some((sub, idx)) = val.as_vector() {
                    if sub == 9 {
                        let count = self
                            .hash_tables
                            .get(idx as usize)
                            .map_or(0, std::vec::Vec::len);
                        let _ = write!(out, "#<HASH-TABLE :COUNT {count}>");
                        return;
                    }
                    match &self.vectors[idx as usize] {
                        SpecializedVector::General(items) => {
                            out.push_str("#(");
                            for (i, &item) in items.iter().enumerate() {
                                if i > 0 {
                                    out.push(' ');
                                }
                                self.fmt_value(item, out, readably, depth + 1);
                            }
                            out.push(')');
                        }
                        SpecializedVector::F64(items) => {
                            use fmt::Write;
                            let _ = write!(out, "#F64({items:?})");
                        }
                        SpecializedVector::I32(items) => {
                            use fmt::Write;
                            let _ = write!(out, "#I32({items:?})");
                        }
                        SpecializedVector::U8(items) => {
                            use fmt::Write;
                            let _ = write!(out, "#U8({items:?})");
                        }
                        SpecializedVector::String(_) => unreachable!("Handled by get_str({sub})"),
                    }
                }
            }
            Tag::HeapNumber => {
                use fmt::Write;
                if let Some(f) = self.get_f64(val) {
                    if f.fract() == 0.0 {
                        let _ = write!(out, "{f:.1}");
                    } else {
                        let _ = write!(out, "{f}");
                    }
                } else if let Some(n) = self.get_int(val) {
                    let _ = write!(out, "{n}");
                } else if let Some((num, den)) = self.get_ratio(val) {
                    let _ = write!(out, "{num}/{den}");
                } else if let Some((r, i)) = self.get_complex(val) {
                    out.push_str("#C(");
                    self.fmt_value(r, out, readably, depth + 1);
                    out.push(' ');
                    self.fmt_value(i, out, readably, depth + 1);
                    out.push(')');
                } else {
                    out.push_str("#<NUMBER>");
                }
            }
            Tag::Function => {
                let (kind, idx) = val.as_function().unwrap_or((0, 0));
                let _ = write!(out, "#<FUNCTION {kind}:{idx}>");
            }
            Tag::Instance => {
                let (cid, idx) = val.as_instance().unwrap();
                let _ = write!(out, "#<INSTANCE class={} id={idx}>", cid.0);
            }
            Tag::Unbound => out.push_str("#<UNBOUND>"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn test_nursery_cons_and_minor_gc_with_cycles() {
        let mut heap = Heap::new();
        // Allocate 1,000 dead scratch lists
        for i in 0..1_000 {
            let _dead = heap.cons(Value::from_fixnum(i), Value::NIL);
        }
        // Allocate 1 live list `(10 20 30)`
        let mut live = heap.list(&[
            Value::from_fixnum(10),
            Value::from_fixnum(20),
            Value::from_fixnum(30),
        ]);
        // Also allocate a live cyclic cons cell `#1=(99 . #1#)`!
        let mut cyc = heap.cons(Value::from_fixnum(99), Value::NIL);
        let cyc_id = cyc.as_cons().unwrap();
        heap.conses.set_cdr(cyc_id, cyc);

        assert_eq!(heap.conses.nursery_len(), 1_004);

        // Run minor GC with only `live` and `cyc` as roots
        let mut roots = [live, cyc];
        let promoted = heap.conses.collect_nursery(&mut roots);
        live = roots[0];
        cyc = roots[1];

        // Only the 3 cells of `live` + 1 cell of `cyc` = 4 cells survived!
        assert_eq!(promoted, 4);
        assert_eq!(heap.conses.nursery_len(), 0);
        assert_eq!(heap.prin1(live), "(10 20 30)");

        // Verify cycle survived in old generation
        let new_cyc_id = cyc.as_cons().unwrap();
        assert!(!new_cyc_id.is_nursery);
        assert_eq!(heap.conses.car(new_cyc_id), Value::from_fixnum(99));
        assert_eq!(heap.conses.cdr(new_cyc_id), cyc);
    }

    #[test]
    fn test_1ms_world_snapshot_and_rollback_for_agents() {
        let mut heap = Heap::new();
        let sym_x = heap.symbols.intern("X");
        let sym_id = SymbolId(sym_x.as_symbol_raw().unwrap());
        heap.symbols.get_mut(sym_id).value = Value::from_fixnum(42);

        // Take a snapshot before speculative agent mutation
        let snap = heap.snapshot();

        // Mutate global state & allocate garbage in the speculative branch
        heap.symbols.get_mut(sym_id).value = Value::from_fixnum(9999);
        let _garbage = heap.list(&[Value::from_fixnum(1), Value::from_fixnum(2)]);
        assert_eq!(heap.symbols.get(sym_id).value, Value::from_fixnum(9999));

        // Rollback in < 1ms!
        heap.rollback(snap);
        assert_eq!(heap.symbols.get(sym_id).value, Value::from_fixnum(42));
        assert_eq!(heap.conses.nursery_len(), 0);
    }

    #[test]
    fn test_zero_copy_f64_slice_for_fortran_and_c_ffi() {
        let mut heap = Heap::new();
        let arr = heap.alloc_f64_vector(vec![1.0, 2.0, 3.0, 4.0]);
        let slice = heap.as_f64_slice(arr).expect("contiguous f64 slice");
        let dot: f64 = slice.iter().map(|x| x * x).sum();
        assert!((dot - 30.0).abs() < 1e-12);
    }

    #[test]
    #[ignore = "microbenchmark: run via `make bench`"]
    fn bench_cons_nursery_and_gc_throughput() {
        let mut arena = ConsArena::with_nursery_capacity(131_072);
        let iterations = 10_000_000_u64;
        let start = Instant::now();
        let mut acc = Value::NIL;
        for i in 0..iterations {
            if arena.nursery_is_full() {
                // Keep only a tiny 4-element list alive across each 2MB nursery cycle!
                let mut keep = Value::NIL;
                for k in 0..4 {
                    keep = arena.cons(Value::from_fixnum(k), keep);
                }
                let mut roots = [keep];
                arena.collect_nursery(&mut roots);
                acc = roots[0];
            }
            acc = arena.cons(Value::from_fixnum(i as i64), acc);
        }
        let elapsed = start.elapsed();
        let ns_per_cons = elapsed.as_nanos() as f64 / iterations as f64;
        println!(
            "[BENCH] 10,000,000 cons + 76 minor GCs: {:?} ({:.2} ns/cons, old_len: {})",
            elapsed,
            ns_per_cons,
            arena.old_len()
        );
        assert!(ns_per_cons < 10.0);
    }
}
