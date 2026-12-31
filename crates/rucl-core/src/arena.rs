//! Two-Generation Contiguous Vector Arenas (`ConsArena` + `Heap`),
//! L2-Cache Nursery GC, 1ms Speculative Snapshots, and Zero-Copy FFI Typed Vectors.

use crate::bigint::{BigInt, ratio_to_f64};
use crate::symbol::{SymbolId, SymbolTable};
use crate::value::{ConsId, Tag, Value};
use std::collections::HashMap;
use std::fmt::{self, Write as _};

/// Ultra-fast non-cryptographic hasher for `u32` arena index maps (replaces SipHash).
#[derive(Default)]
pub struct U32FxHasher(u64);

impl std::hash::Hasher for U32FxHasher {
    #[inline(always)]
    fn finish(&self) -> u64 {
        self.0
    }

    #[inline(always)]
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0.rotate_left(5) ^ u64::from(b)).wrapping_mul(0x517c_c1b7_2722_0a95);
        }
    }

    #[inline(always)]
    fn write_u32(&mut self, i: u32) {
        self.0 = (self.0.rotate_left(5) ^ u64::from(i)).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
}

pub type VectorMetaMap = HashMap<u32, VectorMeta, std::hash::BuildHasherDefault<U32FxHasher>>;

/// Optional metadata for arrays/strings created with fill-pointers, `:adjustable t`, or `:displaced-to`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VectorMeta {
    pub fill_pointer: Option<usize>,
    pub total_size: usize,
    pub adjustable: bool,
    /// Backing character storage for strings with `:fill-pointer` (`total_size` chars),
    /// while `SpecializedVector::String` always stores the active prefix `[..fill_pointer]`.
    pub string_chars: Option<Vec<char>>,
    /// Backing array and element offset when created with `:displaced-to`.
    pub displaced_to: Option<(Value, usize)>,
    /// Multi-dimensional shape when rank != 1 (e.g. `(13, 512)` or `[]` for 0-D).
    pub dimensions: Option<Vec<usize>>,
}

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
    /// Disjoint, fixed-length mutable slice backed by an internal `SpecializedVector::General`
    /// slab at `base_idx` inside `VectorSlab` (eliminates per-vector `malloc`/`free`).
    GeneralSlice {
        base_idx: u32,
        start: u32,
        len: u32,
    },
    /// Mutable UTF-8 Lisp string.
    String(String),
    /// Zero-copy Copy-on-Write slice backed by an immutable `SpecializedVector::String` at
    /// `base_idx` inside `VectorSlab` (zero `Arc`, zero atomics, 12-byte payload).
    StringSlice {
        base_idx: u32,
        start: u32,
        len: u32,
    },
    /// `(simple-array double-float (*))` — contiguous `f64` slice for zero-copy C/Fortran/Rust FFI!
    F64(Vec<f64>),
    /// `(simple-array (signed-byte 32) (*))` — contiguous `i32` slice.
    I32(Vec<i32>),
    /// `(simple-array (unsigned-byte 8) (*))` — contiguous byte buffer.
    U8(Vec<u8>),
}

const _: () = assert!(std::mem::size_of::<SpecializedVector>() == 32);

impl SpecializedVector {
    /// Borrow the underlying UTF-8 `&str` for an owned `String` (use `VectorSlab::str_of`
    /// or `VectorSlab::str_at` to also handle `StringSlice`).
    #[inline]
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(s) => Some(s.as_str()),
            _ => None,
        }
    }

    /// Return a mutable `String` for an owned `String` (use `VectorSlab::make_str_mut_at`
    /// to also handle CoW materialization of `StringSlice`).
    #[inline]
    pub fn make_str_mut(&mut self) -> Option<&mut String> {
        match self {
            Self::String(s) => Some(s),
            _ => None,
        }
    }
}

/// Helper to resolve `&str` from either `String` or `StringSlice` inside a `VectorSlab` slice.
#[inline]
pub fn vec_slice_as_str<'a>(
    items: &'a [SpecializedVector],
    sv: &'a SpecializedVector,
) -> Option<&'a str> {
    match sv {
        SpecializedVector::String(s) => Some(s.as_str()),
        SpecializedVector::StringSlice {
            base_idx,
            start,
            len,
        } => {
            let base = items.get(*base_idx as usize)?.as_str()?;
            let s = *start as usize;
            let e = s + (*len as usize);
            base.get(s..e)
        }
        _ => None,
    }
}

/// Helper to resolve `&[Value]` from either `General` or `GeneralSlice` inside a `VectorSlab` slice.
#[inline]
pub fn vec_slice_as_values<'a>(
    items: &'a [SpecializedVector],
    sv: &'a SpecializedVector,
) -> Option<&'a [Value]> {
    match sv {
        SpecializedVector::General(v) => Some(v.as_slice()),
        SpecializedVector::GeneralSlice {
            base_idx,
            start,
            len,
        } => {
            let s = *start as usize;
            let e = s + (*len as usize);
            match items.get(*base_idx as usize)? {
                SpecializedVector::General(v) => v.get(s..e),
                _ => None,
            }
        }
        _ => None,
    }
}

/// Contiguous storage for [`SpecializedVector`]s with dirty-index tracking so native JIT can
/// synchronize fast flat vector/string descriptors in `O(dirty)` time without scanning the heap.
#[derive(Debug, Default)]
pub struct VectorSlab {
    items: Vec<SpecializedVector>,
    dirty: Vec<u32>,
    free: Vec<u32>,
    free_bitset: Vec<u64>,
    string_pool: Vec<String>,
    general_pool: Vec<Vec<Value>>,
}

impl Clone for VectorSlab {
    fn clone(&self) -> Self {
        Self {
            items: self.items.clone(),
            dirty: Vec::new(),
            free: self.free.clone(),
            free_bitset: Vec::new(),
            string_pool: Vec::new(),
            general_pool: Vec::new(),
        }
    }
}

impl VectorSlab {
    #[inline]
    pub fn general_at(&self, idx: usize) -> Option<&[Value]> {
        let sv = self.items.get(idx)?;
        vec_slice_as_values(&self.items, sv)
    }

    #[inline]
    pub fn general_mut_at(&mut self, idx: usize) -> Option<&mut [Value]> {
        match self.items.get(idx)? {
            SpecializedVector::General(_) => match self.items.get_mut(idx)? {
                SpecializedVector::General(v) => Some(v.as_mut_slice()),
                _ => unreachable!(),
            },
            &SpecializedVector::GeneralSlice {
                base_idx,
                start,
                len,
            } => {
                let s = start as usize;
                let e = s + (len as usize);
                match self.items.get_mut(base_idx as usize)? {
                    SpecializedVector::General(v) => v.get_mut(s..e),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// Materialize a `GeneralSlice` into an owned `SpecializedVector::General` in place.
    #[inline]
    pub fn make_general_mut_at(&mut self, idx: usize) -> Option<&mut Vec<Value>> {
        if let Some(&SpecializedVector::GeneralSlice {
            base_idx,
            start,
            len,
        }) = self.items.get(idx)
        {
            let s = start as usize;
            let e = s + (len as usize);
            let owned = match self.items.get(base_idx as usize)? {
                SpecializedVector::General(v) => v.get(s..e)?.to_vec(),
                _ => return None,
            };
            self.items[idx] = SpecializedVector::General(owned);
            self.mark_dirty(idx as u32);
        }
        match self.items.get_mut(idx)? {
            SpecializedVector::General(v) => Some(v),
            _ => None,
        }
    }

    /// Allocate `count` disjoint fixed-length `GeneralSlice` vectors of length `elem_len`
    /// backed by a single contiguous `Vec<Value>` slab (1 `malloc` instead of `count`).
    /// Returns `(base_idx, slice_indices)`.
    pub fn alloc_general_slab_batch(
        &mut self,
        elem_len: usize,
        count: usize,
        fill: Value,
    ) -> (u32, Vec<u32>) {
        let total = elem_len * count;
        let base_idx = self.alloc(SpecializedVector::General(vec![fill; total]));
        let mut out = Vec::with_capacity(count);
        for i in 0..count {
            let idx = self.alloc(SpecializedVector::GeneralSlice {
                base_idx,
                start: (i * elem_len) as u32,
                len: elem_len as u32,
            });
            out.push(idx);
        }
        (base_idx, out)
    }

    #[inline]
    pub fn str_at(&self, idx: usize) -> Option<&str> {
        let sv = self.items.get(idx)?;
        vec_slice_as_str(&self.items, sv)
    }

    #[inline]
    pub fn make_str_mut_at(&mut self, idx: usize) -> Option<&mut String> {
        if let Some(&SpecializedVector::StringSlice {
            base_idx,
            start,
            len,
        }) = self.items.get(idx)
        {
            let base = self.items.get(base_idx as usize)?.as_str()?;
            let s = start as usize;
            let e = s + (len as usize);
            let owned = base[s..e].to_owned();
            self.items[idx] = SpecializedVector::String(owned);
        }
        self.mark_dirty(idx as u32);
        self.items.get_mut(idx)?.make_str_mut()
    }

    #[inline]
    pub fn push(&mut self, val: SpecializedVector) {
        self.items.push(val);
    }

    #[inline]
    pub fn alloc(&mut self, val: SpecializedVector) -> u32 {
        if let Some(idx) = self.free.pop() {
            self.items[idx as usize] = val;
            self.mark_dirty(idx);
            idx
        } else {
            let idx = self.items.len() as u32;
            self.items.push(val);
            idx
        }
    }

    #[inline]
    pub fn alloc_pooled_str(&mut self, src: &str) -> u32 {
        let mut buf = self.string_pool.pop().unwrap_or_default();
        if buf.capacity() < src.len() {
            buf.reserve(src.len());
        }
        buf.push_str(src);
        self.alloc(SpecializedVector::String(buf))
    }

    #[inline]
    pub fn alloc_pooled_general(&mut self, elems: &[Value]) -> u32 {
        let mut buf = self.general_pool.pop().unwrap_or_default();
        if buf.capacity() < elems.len() {
            buf.reserve(elems.len());
        }
        buf.extend_from_slice(elems);
        self.alloc(SpecializedVector::General(buf))
    }

    #[inline]
    pub fn alloc_pooled_general_filled(&mut self, len: usize, fill: Value) -> u32 {
        let mut buf = self.general_pool.pop().unwrap_or_default();
        if buf.capacity() < len {
            buf.reserve(len);
        }
        buf.resize(len, fill);
        self.alloc(SpecializedVector::General(buf))
    }

    #[inline]
    pub fn live_len(&self) -> usize {
        self.items.len().saturating_sub(self.free.len())
    }

    pub fn sweep_unmarked(&mut self, marked: &[u64]) -> Vec<u32> {
        let len = self.items.len();
        let words = len.div_ceil(64);
        self.free_bitset.clear();
        self.free_bitset.resize(words, 0);
        for &f in &self.free {
            let fi = f as usize;
            if fi < len {
                self.free_bitset[fi / 64] |= 1u64 << (fi % 64);
            }
        }
        let mut swept = Vec::new();
        for (i, slot) in self.items.iter_mut().enumerate() {
            let word = i / 64;
            let bit = 1u64 << (i % 64);
            if (self.free_bitset[word] & bit) != 0 {
                continue;
            }
            let is_marked = marked.get(word).is_some_and(|w| (w & bit) != 0);
            if !is_marked {
                let prev = std::mem::replace(slot, SpecializedVector::U8(Vec::new()));
                match prev {
                    SpecializedVector::String(mut s)
                        if s.capacity() > 0
                            && s.capacity() <= 256
                            && self.string_pool.len() < 4096 =>
                    {
                        s.clear();
                        self.string_pool.push(s);
                    }
                    SpecializedVector::General(mut v)
                        if v.capacity() > 0
                            && v.capacity() <= 32
                            && self.general_pool.len() < 4096 =>
                    {
                        v.clear();
                        self.general_pool.push(v);
                    }
                    _ => {}
                }
                self.free.push(i as u32);
                swept.push(i as u32);
            }
        }
        swept
    }

    #[inline]
    pub fn mark_dirty(&mut self, idx: u32) {
        if self.dirty.last().copied() != Some(idx) {
            self.dirty.push(idx);
        }
    }

    #[inline]
    pub fn get_mut(&mut self, idx: usize) -> Option<&mut SpecializedVector> {
        if let Ok(u) = u32::try_from(idx)
            && idx < self.items.len()
        {
            self.mark_dirty(u);
        }
        self.items.get_mut(idx)
    }

    #[inline]
    pub fn items_and_dirty_mut(&mut self) -> (&mut [SpecializedVector], &mut Vec<u32>) {
        (&mut self.items, &mut self.dirty)
    }
}

impl std::ops::Deref for VectorSlab {
    type Target = [SpecializedVector];

    #[inline]
    fn deref(&self) -> &[SpecializedVector] {
        &self.items
    }
}

impl std::ops::Index<usize> for VectorSlab {
    type Output = SpecializedVector;

    #[inline]
    fn index(&self, idx: usize) -> &SpecializedVector {
        &self.items[idx]
    }
}

impl std::ops::IndexMut<usize> for VectorSlab {
    #[inline]
    fn index_mut(&mut self, idx: usize) -> &mut SpecializedVector {
        if let Ok(u) = u32::try_from(idx) {
            self.mark_dirty(u);
        }
        &mut self.items[idx]
    }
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

    /// Copy any nursery cons cells reachable from `root` into `old`, leaving all
    /// non-root nursery cells untouched. Used for AST forms entering `eval_toplevel` / `eval`
    /// so Tier-0 evaluator Rust frames never hold dangling nursery cons handles across GC.
    pub fn promote_subtree_to_old(&mut self, root: Value) -> Value {
        self.promote_subtree_to_old_with(root, &mut |_, _| {})
    }

    pub fn promote_subtree_to_old_with(
        &mut self,
        root: Value,
        on_map: &mut impl FnMut(u32, u32),
    ) -> Value {
        self.promote_subtree_inner(root, None, on_map)
    }

    /// Promote an AST form to old space while preserving `(QUOTE datum)` identity
    /// so quoted nursery conses remain `EQ` to external references.
    pub fn promote_ast_to_old_with(
        &mut self,
        root: Value,
        quote_sym: Value,
        on_map: &mut impl FnMut(u32, u32),
    ) -> Value {
        self.promote_subtree_inner(root, Some(quote_sym), on_map)
    }

    fn promote_subtree_inner(
        &mut self,
        root: Value,
        quote_sym: Option<Value>,
        on_map: &mut impl FnMut(u32, u32),
    ) -> Value {
        if !root.as_cons().is_some_and(|c| c.is_nursery) {
            return root;
        }
        let mut map: HashMap<u32, u32> = HashMap::new();
        let mut worklist: Vec<u32> = Vec::new();
        let alloc_old_copy = |n_idx: u32,
                              map: &mut HashMap<u32, u32>,
                              old: &mut Vec<Cons>,
                              old_free: &mut Vec<u32>,
                              nursery: &[Cons],
                              worklist: &mut Vec<u32>,
                              on_map: &mut dyn FnMut(u32, u32)|
         -> Value {
            let old_idx = if let Some(&existing) = map.get(&n_idx) {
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
                map.insert(n_idx, idx);
                on_map(n_idx, idx);
                worklist.push(idx);
                idx
            };
            Value::from_cons(ConsId {
                index: old_idx,
                is_nursery: false,
            })
        };

        let root_cid = root.as_cons().unwrap();
        let new_root = alloc_old_copy(
            root_cid.index,
            &mut map,
            &mut self.old,
            &mut self.old_free,
            &self.nursery,
            &mut worklist,
            on_map,
        );
        while let Some(old_idx) = worklist.pop() {
            let cell = self.old[old_idx as usize];
            if quote_sym.is_some_and(|q| q == cell.car)
                && let Some(cdr_id) = cell.cdr.as_cons()
                && cdr_id.is_nursery
            {
                let mut dummy_worklist = Vec::new();
                let new_cdr = alloc_old_copy(
                    cdr_id.index,
                    &mut map,
                    &mut self.old,
                    &mut self.old_free,
                    &self.nursery,
                    &mut dummy_worklist,
                    on_map,
                );
                self.old[old_idx as usize].cdr = new_cdr;
                if let Some(new_cdr_id) = new_cdr.as_cons() {
                    let wrapped = self.old[new_cdr_id.index as usize];
                    if wrapped.car.as_cons().is_some_and(|c| c.is_nursery)
                        || wrapped.cdr.as_cons().is_some_and(|c| c.is_nursery)
                    {
                        self.remembered_set.push(new_cdr_id.index);
                    }
                }
                continue;
            }
            if let Some(car_id) = cell.car.as_cons()
                && car_id.is_nursery
            {
                let new_car = alloc_old_copy(
                    car_id.index,
                    &mut map,
                    &mut self.old,
                    &mut self.old_free,
                    &self.nursery,
                    &mut worklist,
                    on_map,
                );
                self.old[old_idx as usize].car = new_car;
            }
            if let Some(cdr_id) = cell.cdr.as_cons()
                && cdr_id.is_nursery
            {
                let new_cdr = alloc_old_copy(
                    cdr_id.index,
                    &mut map,
                    &mut self.old,
                    &mut self.old_free,
                    &self.nursery,
                    &mut worklist,
                    on_map,
                );
                self.old[old_idx as usize].cdr = new_cdr;
            }
        }
        new_root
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

    /// Look up the forwarded `old` index for a nursery cell promoted in the most recent minor GC.
    #[inline]
    pub fn forwarded_old_index(&self, nursery_idx: u32) -> Option<u32> {
        self.forwarded_scratch
            .get(nursery_idx as usize)
            .copied()
            .filter(|&idx| idx != u32::MAX)
    }

    /// Sweep unmarked old-generation cons cells into `old_free` without moving live slots.
    pub fn sweep_unmarked_old(&mut self, marked: &[u64]) -> usize {
        let len = self.old.len();
        let mut already_free = vec![false; len];
        for &f in &self.old_free {
            if (f as usize) < len {
                already_free[f as usize] = true;
            }
        }
        let mut reclaimed = 0usize;
        for (i, cell) in self.old.iter_mut().enumerate() {
            if already_free[i] {
                continue;
            }
            let word = i / 64;
            let bit = i % 64;
            let is_marked = marked.get(word).is_some_and(|w| (w & (1u64 << bit)) != 0);
            if !is_marked {
                *cell = Cons {
                    car: Value::UNBOUND,
                    cdr: Value::UNBOUND,
                };
                self.old_free.push(i as u32);
                reclaimed += 1;
            }
        }
        self.remembered_set.clear();
        self.major_gc_count += 1;
        reclaimed
    }
}

/// Complete Lisp World Heap (Cons Arena + Symbols + Vectors/Strings + Heap Numbers).
/// Because every reference is a 32-bit integer index (zero raw pointers!),
/// `Heap::snapshot()` and `Heap::rollback()` branch or restore the entire Lisp world in <1ms!
/// Contiguous flat arena for CLOS / `defstruct` instance slots (eliminating one heap
/// `Vec<Value>` allocation per instance and improving cache locality on `SLOT-VALUE`).
#[derive(Clone, Debug, Default)]
pub struct InstanceSlab {
    slots: Vec<Value>,
    descs: Vec<(u32, u32)>,
    free_by_len: [Vec<u32>; 17],
    pub all_dirty: bool,
}

impl InstanceSlab {
    #[inline]
    pub fn len(&self) -> usize {
        self.descs.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.descs.is_empty()
    }

    #[inline]
    fn alloc_range(&mut self, len: usize) -> u32 {
        if len == 0 {
            return 0;
        }
        if len < self.free_by_len.len()
            && let Some(off) = self.free_by_len[len].pop()
        {
            return off;
        }
        let old_ptr = self.slots.as_ptr();
        let off = self.slots.len() as u32;
        self.slots.resize(self.slots.len() + len, Value::NIL);
        if self.slots.as_ptr() != old_ptr {
            self.all_dirty = true;
        }
        off
    }

    #[inline]
    pub fn push(&mut self, vals: &[Value]) -> u32 {
        let len = vals.len();
        let off = self.alloc_range(len);
        if len > 0 {
            let s = off as usize;
            self.slots[s..s + len].copy_from_slice(vals);
        }
        let idx = self.descs.len() as u32;
        self.descs.push((off, len as u32));
        idx
    }

    #[inline]
    pub fn set_slice(&mut self, idx: usize, vals: &[Value]) {
        let new_len = vals.len();
        let (old_off, old_len) = self.descs[idx];
        if old_len as usize == new_len && new_len > 0 {
            let s = old_off as usize;
            self.slots[s..s + new_len].copy_from_slice(vals);
            return;
        }
        if old_len > 0 && (old_len as usize) < self.free_by_len.len() {
            self.free_by_len[old_len as usize].push(old_off);
        }
        let off = self.alloc_range(new_len);
        if new_len > 0 {
            let s = off as usize;
            self.slots[s..s + new_len].copy_from_slice(vals);
        }
        self.descs[idx] = (off, new_len as u32);
    }

    #[inline]
    pub fn clear_slot(&mut self, idx: usize) {
        let (off, len) = self.descs[idx];
        if len > 0 {
            let s = off as usize;
            self.slots[s..s + len as usize].fill(Value::NIL);
            if (len as usize) < self.free_by_len.len() {
                self.free_by_len[len as usize].push(off);
            }
        }
        self.descs[idx] = (0, 0);
    }

    #[inline]
    pub fn get(&self, idx: usize) -> Option<&[Value]> {
        let &(off, len) = self.descs.get(idx)?;
        let s = off as usize;
        self.slots.get(s..s + len as usize)
    }

    #[inline]
    pub fn get_mut(&mut self, idx: usize) -> Option<&mut [Value]> {
        let &(off, len) = self.descs.get(idx)?;
        let s = off as usize;
        self.slots.get_mut(s..s + len as usize)
    }

    #[inline]
    pub fn slots_ptr_and_len(&mut self, idx: usize) -> Option<(*mut Value, u64)> {
        let &(off, len) = self.descs.get(idx)?;
        let s = off as usize;
        let slice = self.slots.get_mut(s..s + len as usize)?;
        Some((slice.as_mut_ptr(), len as u64))
    }

    #[inline]
    pub fn has_nursery_cons(&self, idx: usize) -> bool {
        self.get(idx)
            .is_some_and(|sl| sl.iter().any(|v| v.as_cons().is_some_and(|c| c.is_nursery)))
    }

    #[inline]
    pub fn iter(&self) -> impl Iterator<Item = &[Value]> {
        let slots = &self.slots;
        self.descs
            .iter()
            .map(move |&(off, len)| &slots[off as usize..off as usize + len as usize])
    }
}

impl std::ops::Index<usize> for InstanceSlab {
    type Output = [Value];
    #[inline]
    fn index(&self, idx: usize) -> &[Value] {
        let (off, len) = self.descs[idx];
        &self.slots[off as usize..off as usize + len as usize]
    }
}

impl std::ops::IndexMut<usize> for InstanceSlab {
    #[inline]
    fn index_mut(&mut self, idx: usize) -> &mut [Value] {
        let (off, len) = self.descs[idx];
        &mut self.slots[off as usize..off as usize + len as usize]
    }
}

#[derive(Clone, Debug, Default)]
pub struct Heap {
    pub conses: ConsArena,
    pub symbols: SymbolTable,
    pub vectors: VectorSlab,
    pub vector_meta: VectorMetaMap,
    pub floats: Vec<f64>,
    pub float_free: Vec<u32>,
    pub bignums: Vec<BigInt>,
    pub bignum_free: Vec<u32>,
    pub ratios: Vec<(BigInt, BigInt)>,
    pub ratio_free: Vec<u32>,
    pub complexes: Vec<(Value, Value)>,
    pub complex_free: Vec<u32>,
    /// Slot storage for `defstruct` and CLOS instances (indexed by `u32` inside `Tag::Instance`).
    pub instances: InstanceSlab,
    pub instance_free: Vec<u32>,
    /// Instance indices whose `Vec<Value>` buffer or length changed (e.g., free-slot reuse or sweep).
    pub instance_dirty: Vec<u32>,
    /// Open-addressed O(1) hash tables stored on the heap (`(make-hash-table)`).
    pub hash_tables: Vec<LispHashTable>,
    pub hash_table_free: Vec<u32>,
    /// Hash-table indices whose `buckets`/`entries` changed and need `JitHtDesc` refresh.
    pub hash_table_dirty: Vec<u32>,
    /// Weak pointer slots (`Some(target)` while target is alive, `None` once cleared by Major GC).
    pub weak_pointers: Vec<Option<Value>>,
    pub weak_pointer_free: Vec<u32>,
    /// Optional `SymbolId` backing `RUCL:*COW-SLICES*`. When `None`, CoW slices default to enabled.
    /// Checking the dynamic symbol value directly at slice-creation time keeps global `setf` and
    /// dynamic `(let ((rucl:*cow-slices* ...)) ...)` always in sync with zero hooks on hot paths.
    pub cow_slices_sym: Option<u32>,
}

/// Equality predicate used by a Common Lisp `HASH-TABLE`.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
pub enum HashTest {
    Eq,
    #[default]
    Eql,
    Equal,
    Equalp,
}

#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct HtEntry {
    pub hash: u64,
    pub key: Value,
    pub val: Value,
}

/// Open-addressed, cache-friendly O(1) Common Lisp hash table.
/// Dense `entries` storage keeps `MAPHASH`, `HASH-TABLE-COUNT`, and `CLRHASH` linear & fast,
/// while `buckets` stores `0` (empty), `u32::MAX` (tombstone), or `entry_idx + 1`.
#[derive(Clone, Debug, Default)]
pub struct LispHashTable {
    pub test: HashTest,
    entries: Vec<HtEntry>,
    buckets: Vec<u32>,
    tombstones: usize,
}

impl LispHashTable {
    #[inline]
    pub fn with_capacity_and_test(test: HashTest, size: usize) -> Self {
        if size == 0 {
            return Self {
                test,
                entries: Vec::new(),
                buckets: Vec::new(),
                tombstones: 0,
            };
        }
        let cap = ((size * 10) / 7 + 1).next_power_of_two().max(16);
        Self {
            test,
            entries: Vec::with_capacity(size),
            buckets: vec![0; cap],
            tombstones: 0,
        }
    }

    /// Reset a hash table for pooling, keeping small `buckets`/`entries` capacities alive to avoid malloc/free churn.
    #[inline]
    pub fn reset_for_pool(&mut self) {
        self.entries.clear();
        if self.buckets.len() <= 64 {
            self.buckets.fill(0);
        } else {
            self.buckets = Vec::new();
            self.entries = Vec::new();
        }
        self.tombstones = 0;
    }

    #[inline]
    pub const fn len(&self) -> usize {
        self.entries.len()
    }

    #[inline]
    pub const fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    #[inline]
    pub fn capacity(&self) -> usize {
        self.buckets.len()
    }

    #[inline]
    pub fn clear(&mut self) {
        self.entries.clear();
        self.buckets.fill(0);
        self.tombstones = 0;
    }

    #[inline]
    pub fn iter(&self) -> impl Iterator<Item = (Value, Value)> + '_ {
        self.entries.iter().map(|e| (e.key, e.val))
    }

    #[inline(always)]
    pub fn entry_key(&self, idx: usize) -> Value {
        self.entries[idx].key
    }

    #[inline(always)]
    pub fn entry_val(&self, idx: usize) -> Value {
        self.entries[idx].val
    }

    #[inline]
    pub fn entries_mut(&mut self) -> &mut [HtEntry] {
        &mut self.entries
    }

    #[inline]
    pub fn entries_vec_mut(&mut self) -> &mut Vec<HtEntry> {
        &mut self.entries
    }

    #[inline]
    pub fn buckets_slice_mut(&mut self) -> &mut [u32] {
        &mut self.buckets
    }

    #[inline]
    pub const fn tombstones(&self) -> usize {
        self.tombstones
    }

    pub fn rehash_existing(&mut self) {
        if !self.entries.is_empty() {
            let min_cap = self.buckets.len().max(16);
            self.rehash(min_cap);
        }
    }

    fn rehash(&mut self, min_cap: usize) {
        let cap = min_cap.next_power_of_two().max(16);
        let load_limit = (cap * 3) / 4;
        if load_limit > self.entries.capacity() {
            self.entries.reserve(load_limit - self.entries.len());
        }
        self.buckets.clear();
        self.buckets.resize(cap, 0);
        self.tombstones = 0;
        let mask = cap - 1;
        for (e_idx, entry) in self.entries.iter().enumerate() {
            let mut slot = (entry.hash as usize) & mask;
            while self.buckets[slot] != 0 {
                slot = (slot + 1) & mask;
            }
            self.buckets[slot] = (e_idx + 1) as u32;
        }
    }
}

/// An instant, deterministic point-in-time snapshot of the entire Lisp runtime state.
/// Used by AI coding agents for speculative "tree-of-thought" execution and rollback.
#[derive(Clone, Debug)]
pub struct HeapSnapshot {
    state: Heap,
}

impl HeapSnapshot {
    /// Inspect the immutable snapshot heap state (e.g. for computing world diffs).
    pub fn heap(&self) -> &Heap {
        &self.state
    }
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
        self.conses.nursery.reserve(items.len());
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
        let idx = self.vectors.alloc_pooled_str(s);
        Value::from_vector(1, idx)
    }

    /// Allocate a Lisp string from an already-owned `String` without copying into a second `String`.
    pub fn alloc_owned_str(&mut self, s: String) -> Value {
        if let Some(short) = Value::from_short_str(&s) {
            return short;
        }
        let idx = self.vectors.alloc(SpecializedVector::String(s));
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
                    if let Some(s) = self.vectors[idx as usize].as_str() {
                        return Some(s.to_owned());
                    }
                }
                None
            }
            _ => None,
        }
    }

    /// Returns `true` if `val` is a valid Lisp string (`ShortStr` or `SpecializedVector::String`), without allocating.
    #[inline]
    pub fn is_str(&self, val: Value) -> bool {
        match val.tag() {
            Tag::ShortStr => val.as_short_str_bytes().is_some(),
            Tag::Vector => {
                matches!(val.as_vector(), Some((1, idx)) if (idx as usize) < self.vectors.len())
            }
            _ => false,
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
                    && let Some(s) = self.vectors.str_at(idx as usize)
                {
                    return Some(f(s));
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
        if self.cow_slices_enabled()
            && let Some((1, idx)) = val.as_vector()
        {
            let i = idx as usize;
            if let Some(&SpecializedVector::StringSlice {
                base_idx,
                start,
                len: plen,
            }) = self.vectors.items.get(i)
            {
                let st = start as usize;
                let en = st + (plen as usize);
                if byte_end <= en - st {
                    let new_slice = SpecializedVector::StringSlice {
                        base_idx,
                        start: (st + byte_start) as u32,
                        len: len as u32,
                    };
                    let new_idx = self.vectors.alloc(new_slice);
                    return Some(Value::from_vector(1, new_idx));
                }
            }
            if let Some(SpecializedVector::String(s)) = self.vectors.items.get(i)
                && s.len() >= 24
                && byte_end <= s.len()
                && u32::try_from(s.len()).is_ok()
            {
                let parent_len = s.len() as u32;
                let owned = std::mem::replace(
                    &mut self.vectors.items[i],
                    SpecializedVector::General(Vec::new()),
                );
                let base_idx = self.vectors.alloc(owned);
                self.vectors.items[i] = SpecializedVector::StringSlice {
                    base_idx,
                    start: 0,
                    len: parent_len,
                };
                self.vectors.mark_dirty(idx);
                let child = SpecializedVector::StringSlice {
                    base_idx,
                    start: byte_start as u32,
                    len: len as u32,
                };
                let new_idx = self.vectors.alloc(child);
                return Some(Value::from_vector(1, new_idx));
            }
        }
        if len <= 128 {
            let mut tmp = [0u8; 128];
            let copied = self.with_str(val, |s| {
                tmp[..len].copy_from_slice(&s.as_bytes()[byte_start..byte_end]);
            });
            copied?;
            let sub = std::str::from_utf8(&tmp[..len]).ok()?;
            let idx = self.vectors.alloc_pooled_str(sub);
            return Some(Value::from_vector(1, idx));
        }
        let owned = self.with_str(val, |s| s[byte_start..byte_end].to_string())?;
        Some(self.alloc_owned_str(owned))
    }

    /// Returns `true` when zero-copy CoW string slicing is enabled (controlled by `RUCL:*COW-SLICES*`).
    #[inline(always)]
    pub fn cow_slices_enabled(&self) -> bool {
        match self.cow_slices_sym {
            Some(sym_id) => !self.symbols.val(SymbolId(sym_id)).is_nil(),
            None => true,
        }
    }

    /// Slice a string `Value` by character indices `[char_start..char_end]` using zero-copy
    /// Copy-on-Write `StringSlice` views when `RUCL:*COW-SLICES*` is non-NIL and the parent is
    /// a heap string (`>= 24` bytes) or already a `StringSlice`, preserving full ANSI mutability semantics.
    pub fn alloc_subseq_str(
        &mut self,
        val: Value,
        char_start: usize,
        char_end: Option<usize>,
    ) -> Option<Value> {
        self.alloc_subseq_str_hint(val, char_start, char_end, false)
    }

    pub fn alloc_subseq_str_hint(
        &mut self,
        val: Value,
        char_start: usize,
        char_end: Option<usize>,
        known_ascii: bool,
    ) -> Option<Value> {
        #[inline]
        fn slice_bounds(
            s: &str,
            char_start: usize,
            char_end: Option<usize>,
            known_ascii: bool,
        ) -> (usize, usize) {
            if known_ascii || s.is_ascii() {
                let st = char_start.min(s.len());
                let en = char_end.unwrap_or(s.len()).min(s.len()).max(st);
                (st, en)
            } else {
                let mut st = s.len();
                let mut en = s.len();
                for (count, (idx, _)) in s.char_indices().enumerate() {
                    if count == char_start {
                        st = idx;
                    }
                    if Some(count) == char_end {
                        en = idx;
                        break;
                    }
                }
                (st, en.max(st))
            }
        }

        if self.cow_slices_enabled()
            && let Some((1, idx)) = val.as_vector()
        {
            let i = idx as usize;
            // Fast path: slicing an existing StringSlice is O(1) with zero byte copy or atomics.
            if let Some(&SpecializedVector::StringSlice {
                base_idx,
                start,
                len,
            }) = self.vectors.items.get(i)
            {
                let st = start as usize;
                let en = st + (len as usize);
                let (b_start, b_end) = {
                    let base = self.vectors.items.get(base_idx as usize)?.as_str()?;
                    slice_bounds(&base[st..en], char_start, char_end, known_ascii)
                };
                let new_slice = SpecializedVector::StringSlice {
                    base_idx,
                    start: (st + b_start) as u32,
                    len: (b_end - b_start) as u32,
                };
                let new_idx = self.vectors.alloc(new_slice);
                return Some(Value::from_vector(1, new_idx));
            }
            // Promote larger heap strings (`>= 24` bytes) once into an immutable VectorSlab slot
            // so repeated slices perform zero byte copies, String allocs, or atomic refcounts.
            if let Some(SpecializedVector::String(s)) = self.vectors.items.get(i)
                && s.len() >= 24
                && u32::try_from(s.len()).is_ok()
            {
                let (b_start, b_end) = slice_bounds(s, char_start, char_end, known_ascii);
                let parent_len = s.len() as u32;
                let owned = std::mem::replace(
                    &mut self.vectors.items[i],
                    SpecializedVector::General(Vec::new()),
                );
                let base_idx = self.vectors.alloc(owned);
                self.vectors.items[i] = SpecializedVector::StringSlice {
                    base_idx,
                    start: 0,
                    len: parent_len,
                };
                self.vectors.mark_dirty(idx);
                let child = SpecializedVector::StringSlice {
                    base_idx,
                    start: b_start as u32,
                    len: (b_end - b_start) as u32,
                };
                let new_idx = self.vectors.alloc(child);
                return Some(Value::from_vector(1, new_idx));
            }
        }

        let mut buf = self.vectors.string_pool.pop().unwrap_or_default();
        let ok = if let Some((1, idx)) = val.as_vector() {
            match self.vectors.items.get(idx as usize) {
                Some(SpecializedVector::String(s)) => {
                    let (b_start, b_end) = slice_bounds(s, char_start, char_end, known_ascii);
                    buf.push_str(&s[b_start..b_end]);
                    true
                }
                _ => false,
            }
        } else if let Some((bytes, len)) = val.as_short_str_bytes() {
            if let Ok(s) = std::str::from_utf8(&bytes[..len]) {
                let (b_start, b_end) = slice_bounds(s, char_start, char_end, known_ascii);
                buf.push_str(&s[b_start..b_end]);
                true
            } else {
                false
            }
        } else {
            false
        };
        if ok {
            let idx = self.vectors.alloc(SpecializedVector::String(buf));
            Some(Value::from_vector(1, idx))
        } else {
            if self.vectors.string_pool.len() < 4096 {
                buf.clear();
                self.vectors.string_pool.push(buf);
            }
            None
        }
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
        let idx = if elems.len() <= 32 && elems.is_empty() {
            self.vectors.alloc_pooled_general(&elems)
        } else {
            self.vectors.alloc(SpecializedVector::General(elems))
        };
        Value::from_vector(0, idx)
    }

    /// Allocate a general vector from a borrowed slice, reusing pooled buffers when `elems.len() <= 32`.
    pub fn alloc_vector_slice(&mut self, elems: &[Value]) -> Value {
        let idx = if elems.len() <= 32 {
            self.vectors.alloc_pooled_general(elems)
        } else {
            self.vectors
                .alloc(SpecializedVector::General(elems.to_vec()))
        };
        Value::from_vector(0, idx)
    }

    /// Allocate a general vector filled with `len` copies of `fill`, reusing pooled buffers when possible.
    pub fn alloc_vector_filled(&mut self, len: usize, fill: Value) -> Value {
        let idx = if len <= 32 {
            self.vectors.alloc_pooled_general_filled(len, fill)
        } else {
            self.vectors.alloc(SpecializedVector::General(vec![fill; len]))
        };
        Value::from_vector(0, idx)
    }

    /// Allocate a bit-vector (`#*1010` or `(make-array ... :element-type 'bit)`).
    pub fn alloc_bit_vector(
        &mut self,
        bits: Vec<u8>,
        fill_pointer: Option<usize>,
        adjustable: bool,
    ) -> Value {
        let total_size = bits.len();
        let idx = self.vectors.alloc(SpecializedVector::U8(bits));
        if fill_pointer.is_some() || adjustable {
            self.vector_meta.insert(
                idx,
                VectorMeta {
                    fill_pointer: fill_pointer.map(|n| n.min(total_size)),
                    total_size,
                    adjustable,
                    ..VectorMeta::default()
                },
            );
            self.vectors.mark_dirty(idx);
        }
        Value::from_vector(5, idx)
    }

    /// Allocate a mutable heap-backed string (even for length <= 6), bypassing immutable `ShortStr`.
    pub fn alloc_mutable_string(&mut self, s: String) -> Value {
        let len = s.chars().count();
        let idx = self.vectors.alloc(SpecializedVector::String(s));
        self.vector_meta.insert(
            idx,
            VectorMeta {
                total_size: len,
                ..VectorMeta::default()
            },
        );
        Value::from_vector(1, idx)
    }

    /// Allocate a character vector (`(make-array n :element-type 'character ...)`).
    pub fn alloc_managed_char_array(
        &mut self,
        chars: Vec<char>,
        fill_pointer: Option<usize>,
        adjustable: bool,
    ) -> Value {
        let total_size = chars.len();
        let fp = fill_pointer.map(|n| n.min(total_size));
        let active: String = match fp {
            Some(n) => chars[..n].iter().collect(),
            None => chars.iter().collect(),
        };
        let string_chars = fp.map(|_| chars);
        let idx = self.vectors.alloc(SpecializedVector::String(active));
        self.vector_meta.insert(
            idx,
            VectorMeta {
                fill_pointer: fp,
                total_size,
                adjustable,
                string_chars,
                displaced_to: None,
                dimensions: None,
            },
        );
        self.vectors.mark_dirty(idx);
        Value::from_vector(1, idx)
    }

    /// Allocate a general array with optional fill-pointer and `:adjustable`.
    pub fn alloc_managed_general_array(
        &mut self,
        elems: Vec<Value>,
        fill_pointer: Option<usize>,
        adjustable: bool,
    ) -> Value {
        let total_size = elems.len();
        let fp = fill_pointer.map(|n| n.min(total_size));
        let idx = self.vectors.alloc(SpecializedVector::General(elems));
        self.vector_meta.insert(
            idx,
            VectorMeta {
                fill_pointer: fp,
                total_size,
                adjustable,
                ..VectorMeta::default()
            },
        );
        self.vectors.mark_dirty(idx);
        Value::from_vector(0, idx)
    }

    #[inline]
    pub fn vector_active_len(&self, val: Value) -> Option<usize> {
        if val.tag() == Tag::ShortStr {
            return self.with_str(val, |s| s.chars().count());
        }
        let (sub, idx) = val.as_vector()?;
        if sub == 9 {
            return None;
        }
        if let Some(fp) = self.vector_meta.get(&idx).and_then(|m| m.fill_pointer) {
            return Some(fp);
        }
        match self.vectors.get(idx as usize)? {
            SpecializedVector::General(v) => Some(v.len()),
            SpecializedVector::GeneralSlice { len, .. } => Some(*len as usize),
            SpecializedVector::String(s) => Some(s.chars().count()),
            SpecializedVector::StringSlice {
                base_idx,
                start,
                len,
            } => {
                let s = *start as usize;
                let e = s + (*len as usize);
                self.vectors
                    .get(*base_idx as usize)?
                    .as_str()?
                    .get(s..e)
                    .map(|sl| sl.chars().count())
            }
            SpecializedVector::F64(v) => Some(v.len()),
            SpecializedVector::I32(v) => Some(v.len()),
            SpecializedVector::U8(v) => Some(v.len()),
        }
    }

    #[inline]
    pub fn vector_total_size(&self, val: Value) -> Option<usize> {
        if val.tag() == Tag::ShortStr {
            return self.with_str(val, |s| s.chars().count());
        }
        let (sub, idx) = val.as_vector()?;
        if sub == 9 {
            return None;
        }
        if let Some(meta) = self.vector_meta.get(&idx) {
            return Some(meta.total_size);
        }
        match self.vectors.get(idx as usize)? {
            SpecializedVector::General(v) => Some(v.len()),
            SpecializedVector::GeneralSlice { len, .. } => Some(*len as usize),
            SpecializedVector::String(s) => Some(s.chars().count()),
            SpecializedVector::StringSlice {
                base_idx,
                start,
                len,
            } => {
                let s = *start as usize;
                let e = s + (*len as usize);
                self.vectors
                    .get(*base_idx as usize)?
                    .as_str()?
                    .get(s..e)
                    .map(|sl| sl.chars().count())
            }
            SpecializedVector::F64(v) => Some(v.len()),
            SpecializedVector::I32(v) => Some(v.len()),
            SpecializedVector::U8(v) => Some(v.len()),
        }
    }

    pub fn set_vector_dimensions(&mut self, val: Value, dims: Vec<usize>) {
        if let Some((_, idx)) = val.as_vector() {
            let total_size = self.vector_total_size(val).unwrap_or(0);
            let meta = self.vector_meta.entry(idx).or_insert_with(|| VectorMeta {
                total_size,
                ..VectorMeta::default()
            });
            meta.dimensions = Some(dims);
        }
    }

    #[inline]
    pub fn vector_dimensions(&self, val: Value) -> Option<&[usize]> {
        let (sub, idx) = val.as_vector()?;
        if sub == 9 {
            return None;
        }
        self.vector_meta.get(&idx)?.dimensions.as_deref()
    }

    pub fn compute_row_major_index(
        &self,
        val: Value,
        subscripts: &[usize],
    ) -> Result<usize, String> {
        if let Some(dims) = self.vector_dimensions(val) {
            if subscripts.len() != dims.len() {
                return Err(format!(
                    "Expected {} subscripts for array of rank {}, got {}",
                    dims.len(),
                    dims.len(),
                    subscripts.len()
                ));
            }
            let mut flat = 0usize;
            for (&sub, &dim) in subscripts.iter().zip(dims.iter()) {
                if sub >= dim {
                    return Err(format!(
                        "Array subscript {sub} out of bounds for dimension of size {dim}"
                    ));
                }
                flat = flat * dim + sub;
            }
            Ok(flat)
        } else if subscripts.len() == 1 {
            Ok(subscripts[0])
        } else {
            Err(format!(
                "Expected 1 subscript for 1-D vector, got {}",
                subscripts.len()
            ))
        }
    }

    #[inline]
    pub fn vector_fill_pointer(&self, val: Value) -> Option<usize> {
        let (sub, idx) = val.as_vector()?;
        if sub == 9 {
            return None;
        }
        self.vector_meta.get(&idx).and_then(|m| m.fill_pointer)
    }

    #[inline]
    pub fn vector_adjustable(&self, val: Value) -> bool {
        val.as_vector()
            .filter(|&(sub, _)| sub != 9)
            .is_some_and(|(_, idx)| self.vector_meta.get(&idx).is_some_and(|m| m.adjustable))
    }

    /// Reverse a heap vector or string's active elements in-place for `CL:NREVERSE`.
    pub fn reverse_vector_in_place(&mut self, val: Value) -> Option<Value> {
        let (sub, idx) = val.as_vector()?;
        if sub == 9 {
            return None;
        }
        let meta_fp = self.vector_meta.get(&idx).and_then(|m| m.fill_pointer);
        if let Some(meta) = self.vector_meta.get_mut(&idx)
            && let Some(chars) = &mut meta.string_chars
        {
            let active = meta_fp.unwrap_or(meta.total_size).min(chars.len());
            chars[..active].reverse();
            self.sync_char_prefix(idx);
            self.vectors.mark_dirty(idx);
            return Some(val);
        }
        if let Some(&SpecializedVector::StringSlice {
            base_idx,
            start,
            len,
        }) = self.vectors.get(idx as usize)
        {
            let st = start as usize;
            let en = st + (len as usize);
            let rev: String = self.vectors[base_idx as usize]
                .as_str()?[st..en]
                .chars()
                .rev()
                .collect();
            self.vectors[idx as usize] = SpecializedVector::String(rev);
            self.vectors.mark_dirty(idx);
            return Some(val);
        }
        if matches!(self.vectors.get(idx as usize), Some(SpecializedVector::GeneralSlice { .. })) {
            let v = self.vectors.general_mut_at(idx as usize)?;
            let end = meta_fp.unwrap_or(v.len()).min(v.len());
            v[..end].reverse();
            self.vectors.mark_dirty(idx);
            return Some(val);
        }
        let vec = self.vectors.get_mut(idx as usize)?;
        match vec {
            SpecializedVector::General(v) => {
                let end = meta_fp.unwrap_or(v.len()).min(v.len());
                v[..end].reverse();
            }
            SpecializedVector::GeneralSlice { .. } | SpecializedVector::StringSlice { .. } => {
                unreachable!()
            }
            SpecializedVector::F64(v) => {
                let end = meta_fp.unwrap_or(v.len()).min(v.len());
                v[..end].reverse();
            }
            SpecializedVector::I32(v) => {
                let end = meta_fp.unwrap_or(v.len()).min(v.len());
                v[..end].reverse();
            }
            SpecializedVector::U8(v) => {
                let end = meta_fp.unwrap_or(v.len()).min(v.len());
                v[..end].reverse();
            }
            SpecializedVector::String(s) => {
                let rev: String = s.chars().rev().collect();
                *s = rev;
            }
        }
        self.vectors.mark_dirty(idx);
        Some(val)
    }

    fn sync_char_prefix(&mut self, idx: u32) {
        if let Some(meta) = self.vector_meta.get(&idx)
            && let Some(chars) = &meta.string_chars
        {
            let active = meta
                .fill_pointer
                .unwrap_or(meta.total_size)
                .min(chars.len());
            let prefix: String = chars[..active].iter().collect();
            if let Some(s) = self.vectors.make_str_mut_at(idx as usize) {
                *s = prefix;
            }
        }
    }

    pub fn set_vector_fill_pointer(&mut self, val: Value, new_fp: usize) -> Result<usize, String> {
        let Some((sub, idx)) = val.as_vector() else {
            return Err("Expected a vector with fill-pointer".to_string());
        };
        if sub == 9 {
            return Err("Hash table is not a vector".to_string());
        }
        let Some(meta) = self.vector_meta.get_mut(&idx) else {
            return Err("Vector does not have a fill pointer".to_string());
        };
        if meta.fill_pointer.is_none() {
            return Err("Vector does not have a fill pointer".to_string());
        }
        if new_fp > meta.total_size {
            return Err(format!(
                "Fill pointer {new_fp} exceeds array total size {}",
                meta.total_size
            ));
        }
        meta.fill_pointer = Some(new_fp);
        self.vectors.mark_dirty(idx);
        self.sync_char_prefix(idx);
        Ok(new_fp)
    }

    pub fn vector_push(
        &mut self,
        item: Value,
        arr: Value,
        extend_by: Option<usize>,
    ) -> Result<Option<usize>, String> {
        let Some((sub, idx)) = arr.as_vector() else {
            return Err("VECTOR-PUSH requires a vector with fill-pointer".to_string());
        };
        if sub == 9 {
            return Err("Hash table is not a vector".to_string());
        }
        let (fp, cap, has_fp) = match self.vector_meta.get(&idx) {
            Some(m) => (
                m.fill_pointer.unwrap_or(0),
                m.total_size,
                m.fill_pointer.is_some(),
            ),
            None => (0, 0, false),
        };
        if !has_fp {
            return Err("Vector does not have a fill pointer".to_string());
        }
        if fp >= cap {
            let Some(ext) = extend_by else {
                return Ok(None);
            };
            let grow = ext.max(cap.max(4));
            let new_cap = (cap + grow).max(fp + 1);
            if let Some(meta) = self.vector_meta.get_mut(&idx) {
                meta.total_size = new_cap;
                if let Some(chars) = &mut meta.string_chars {
                    chars.resize(new_cap, '\0');
                }
            }
            match &mut self.vectors[idx as usize] {
                SpecializedVector::General(vec) => vec.resize(new_cap, Value::NIL),
                SpecializedVector::GeneralSlice { .. } => {
                    if let Some(vec) = self.vectors.make_general_mut_at(idx as usize) {
                        vec.resize(new_cap, Value::NIL);
                    }
                }
                SpecializedVector::F64(vec) => vec.resize(new_cap, 0.0),
                SpecializedVector::I32(vec) => vec.resize(new_cap, 0),
                SpecializedVector::U8(vec) => vec.resize(new_cap, 0),
                SpecializedVector::String(_) | SpecializedVector::StringSlice { .. } => {}
            }
        }
        enum PushVal {
            General,
            Char(char),
            F64(f64),
            I32(i32),
            U8(u8),
        }
        let val = match &self.vectors[idx as usize] {
            SpecializedVector::General(_) | SpecializedVector::GeneralSlice { .. } => {
                PushVal::General
            }
            SpecializedVector::String(_) | SpecializedVector::StringSlice { .. } => PushVal::Char(
                item.as_char()
                    .ok_or_else(|| "Character vector requires CHARACTER element".to_string())?,
            ),
            SpecializedVector::F64(_) => PushVal::F64(
                self.get_f64(item)
                    .ok_or_else(|| "F64 vector requires REAL element".to_string())?,
            ),
            SpecializedVector::I32(_) => PushVal::I32(
                self.get_int(item)
                    .ok_or_else(|| "I32 vector requires INTEGER element".to_string())?
                    as i32,
            ),
            SpecializedVector::U8(_) => PushVal::U8(
                self.get_int(item)
                    .ok_or_else(|| "U8 vector requires byte element".to_string())?
                    as u8,
            ),
        };
        let (target_arr, target_fp) = self.resolve_displaced(arr, fp);
        let target_idx = target_arr.as_vector().map_or(idx, |(_, i)| i);
        match (&mut self.vectors[target_idx as usize], val) {
            (SpecializedVector::General(vec), PushVal::General) => vec[target_fp] = item,
            (SpecializedVector::GeneralSlice { .. }, PushVal::General) => {
                if let Some(sl) = self.vectors.general_mut_at(target_idx as usize) {
                    sl[target_fp] = item;
                }
            }
            (SpecializedVector::String(_) | SpecializedVector::StringSlice { .. }, PushVal::Char(ch)) => {
                if let Some(meta) = self.vector_meta.get_mut(&target_idx)
                    && let Some(chars) = &mut meta.string_chars
                {
                    chars[target_fp] = ch;
                } else if let Some(s) = self.vectors.make_str_mut_at(target_idx as usize) {
                    let mut chars: Vec<char> = s.chars().collect();
                    if target_fp < chars.len() {
                        chars[target_fp] = ch;
                        *s = chars.into_iter().collect();
                    }
                }
            }
            (SpecializedVector::F64(vec), PushVal::F64(f)) => vec[target_fp] = f,
            (SpecializedVector::I32(vec), PushVal::I32(n)) => vec[target_fp] = n,
            (SpecializedVector::U8(vec), PushVal::U8(n)) => vec[target_fp] = n,
            _ => unreachable!(),
        }
        if let Some(meta) = self.vector_meta.get_mut(&idx) {
            meta.fill_pointer = Some(fp + 1);
        }
        self.vectors.mark_dirty(target_idx);
        self.sync_char_prefix(target_idx);
        Ok(Some(fp))
    }

    pub fn vector_pop(&mut self, arr: Value) -> Result<Value, String> {
        let Some((sub, idx)) = arr.as_vector() else {
            return Err("VECTOR-POP requires a vector with fill-pointer".to_string());
        };
        if sub == 9 {
            return Err("Hash table is not a vector".to_string());
        }
        let fp = self
            .vector_meta
            .get(&idx)
            .and_then(|m| m.fill_pointer)
            .ok_or_else(|| "Vector does not have a fill pointer".to_string())?;
        if fp == 0 {
            return Err("Fill pointer is zero; cannot VECTOR-POP".to_string());
        }
        let new_fp = fp - 1;
        let popped = match &self.vectors[idx as usize] {
            SpecializedVector::General(vec) => vec[new_fp],
            SpecializedVector::GeneralSlice { .. } => self
                .vectors
                .general_at(idx as usize)
                .and_then(|s| s.get(new_fp).copied())
                .ok_or_else(|| "Invalid GeneralSlice backing".to_string())?,
            SpecializedVector::String(_) | SpecializedVector::StringSlice { .. } => {
                let ch = self
                    .vector_meta
                    .get(&idx)
                    .and_then(|m| m.string_chars.as_ref())
                    .and_then(|c| c.get(new_fp).copied())
                    .ok_or_else(|| "Missing backing characters for string".to_string())?;
                Value::from_char(ch)
            }
            SpecializedVector::F64(vec) => self.alloc_f64(vec[new_fp]),
            SpecializedVector::I32(vec) => Value::from_fixnum(i64::from(vec[new_fp])),
            SpecializedVector::U8(vec) => Value::from_fixnum(i64::from(vec[new_fp])),
        };
        if let Some(meta) = self.vector_meta.get_mut(&idx) {
            meta.fill_pointer = Some(new_fp);
        }
        self.vectors.mark_dirty(idx);
        self.sync_char_prefix(idx);
        Ok(popped)
    }

    pub fn adjust_array(
        &mut self,
        arr: Value,
        new_len: usize,
        init_elem: Option<Value>,
        init_contents: Option<&[Value]>,
        fill_pointer: Option<usize>,
    ) -> Result<Value, String> {
        if arr.as_short_str_bytes().is_some() {
            let mut chars: Vec<char> = self.get_str(arr).unwrap_or_default().chars().collect();
            if let Some(vals) = init_contents {
                chars = (0..new_len)
                    .map(|i| vals.get(i).and_then(|v| v.as_char()).unwrap_or('\0'))
                    .collect();
            } else {
                chars.resize(new_len, init_elem.and_then(Value::as_char).unwrap_or('\0'));
            }
            return Ok(self.alloc_managed_char_array(chars, fill_pointer, false));
        }
        let Some((sub, idx)) = arr.as_vector() else {
            return Err("ADJUST-ARRAY requires a vector or string".to_string());
        };
        if sub == 9 {
            return Err("Hash table is not an array".to_string());
        }
        let is_adjustable = self.vector_meta.get(&idx).is_some_and(|m| m.adjustable);
        let target_idx = if is_adjustable {
            idx
        } else {
            let cloned_vec = self.vectors[idx as usize].clone();
            let new_idx = self.vectors.alloc(cloned_vec);
            if let Some(m) = self.vector_meta.get(&idx).cloned() {
                self.vector_meta.insert(new_idx, m);
            }
            new_idx
        };

        let existing_fp = self
            .vector_meta
            .get(&target_idx)
            .and_then(|m| m.fill_pointer);
        let new_fp = fill_pointer.or(existing_fp).map(|n| n.min(new_len));

        match self.vectors[target_idx as usize].clone() {
            SpecializedVector::General(mut vec) => {
                if let Some(vals) = init_contents {
                    vec = (0..new_len)
                        .map(|i| vals.get(i).copied().unwrap_or(Value::NIL))
                        .collect();
                } else {
                    vec.resize(new_len, init_elem.unwrap_or(Value::NIL));
                }
                self.vectors[target_idx as usize] = SpecializedVector::General(vec);
            }
            SpecializedVector::GeneralSlice { .. } => {
                let mut vec = self
                    .vectors
                    .general_at(target_idx as usize)
                    .unwrap_or(&[])
                    .to_vec();
                if let Some(vals) = init_contents {
                    vec = (0..new_len)
                        .map(|i| vals.get(i).copied().unwrap_or(Value::NIL))
                        .collect();
                } else {
                    vec.resize(new_len, init_elem.unwrap_or(Value::NIL));
                }
                self.vectors[target_idx as usize] = SpecializedVector::General(vec);
            }
            SpecializedVector::F64(mut vec) => {
                let fill = init_elem.and_then(|v| self.get_f64(v)).unwrap_or(0.0);
                if let Some(vals) = init_contents {
                    vec = (0..new_len)
                        .map(|i| vals.get(i).and_then(|v| self.get_f64(*v)).unwrap_or(fill))
                        .collect();
                } else {
                    vec.resize(new_len, fill);
                }
                self.vectors[target_idx as usize] = SpecializedVector::F64(vec);
            }
            SpecializedVector::I32(mut vec) => {
                let fill = init_elem.and_then(|v| self.get_int(v)).unwrap_or(0) as i32;
                if let Some(vals) = init_contents {
                    vec = (0..new_len)
                        .map(|i| {
                            vals.get(i)
                                .and_then(|v| self.get_int(*v))
                                .map_or(fill, |n| n as i32)
                        })
                        .collect();
                } else {
                    vec.resize(new_len, fill);
                }
                self.vectors[target_idx as usize] = SpecializedVector::I32(vec);
            }
            SpecializedVector::U8(mut vec) => {
                let fill = init_elem.and_then(|v| self.get_int(v)).unwrap_or(0) as u8;
                if let Some(vals) = init_contents {
                    vec = (0..new_len)
                        .map(|i| {
                            vals.get(i)
                                .and_then(|v| self.get_int(*v))
                                .map_or(fill, |n| n as u8)
                        })
                        .collect();
                } else {
                    vec.resize(new_len, fill);
                }
                self.vectors[target_idx as usize] = SpecializedVector::U8(vec);
            }
            SpecializedVector::String(s) => {
                let mut chars = self
                    .vector_meta
                    .get(&target_idx)
                    .and_then(|m| m.string_chars.clone())
                    .unwrap_or_else(|| s.chars().collect());
                let fill = init_elem.and_then(Value::as_char).unwrap_or('\0');
                if let Some(vals) = init_contents {
                    chars = (0..new_len)
                        .map(|i| vals.get(i).and_then(|v| v.as_char()).unwrap_or(fill))
                        .collect();
                } else {
                    chars.resize(new_len, fill);
                }
                let updated: String = chars.iter().collect();
                self.vectors[target_idx as usize] = SpecializedVector::String(updated);
                self.vector_meta.insert(
                    target_idx,
                    VectorMeta {
                        fill_pointer: new_fp,
                        total_size: new_len,
                        adjustable: is_adjustable,
                        string_chars: Some(chars),
                        displaced_to: None,
                        dimensions: None,
                    },
                );
                self.sync_char_prefix(target_idx);
                return Ok(if is_adjustable {
                    arr
                } else {
                    Value::from_vector(sub, target_idx)
                });
            }
            SpecializedVector::StringSlice {
                base_idx,
                start,
                len,
            } => {
                let st = start as usize;
                let en = st + (len as usize);
                let mut chars = self
                    .vector_meta
                    .get(&target_idx)
                    .and_then(|m| m.string_chars.clone())
                    .unwrap_or_else(|| {
                        self.vectors[base_idx as usize]
                            .as_str()
                            .unwrap_or("")[st..en]
                            .chars()
                            .collect()
                    });
                let fill = init_elem.and_then(Value::as_char).unwrap_or('\0');
                if let Some(vals) = init_contents {
                    chars = (0..new_len)
                        .map(|i| vals.get(i).and_then(|v| v.as_char()).unwrap_or(fill))
                        .collect();
                } else {
                    chars.resize(new_len, fill);
                }
                let updated: String = chars.iter().collect();
                self.vectors[target_idx as usize] = SpecializedVector::String(updated);
                self.vector_meta.insert(
                    target_idx,
                    VectorMeta {
                        fill_pointer: new_fp,
                        total_size: new_len,
                        adjustable: is_adjustable,
                        string_chars: Some(chars),
                        displaced_to: None,
                        dimensions: None,
                    },
                );
                self.sync_char_prefix(target_idx);
                return Ok(if is_adjustable {
                    arr
                } else {
                    Value::from_vector(sub, target_idx)
                });
            }
        }

        if new_fp.is_some() || is_adjustable || self.vector_meta.contains_key(&target_idx) {
            self.vector_meta.insert(
                target_idx,
                VectorMeta {
                    fill_pointer: new_fp,
                    total_size: new_len,
                    adjustable: is_adjustable,
                    ..VectorMeta::default()
                },
            );
            self.vectors.mark_dirty(target_idx);
        }
        Ok(if is_adjustable {
            arr
        } else {
            Value::from_vector(sub, target_idx)
        })
    }

    /// Record `:displaced-to` backing storage metadata for a vector/string array.
    pub fn set_vector_displacement(&mut self, arr: Value, target: Value, offset: usize) {
        let Some((sub, idx)) = arr.as_vector() else {
            return;
        };
        if sub == 9 {
            return;
        }
        let total_size = self.vector_total_size(arr).unwrap_or(0);
        let meta = self.vector_meta.entry(idx).or_insert_with(|| VectorMeta {
            total_size,
            ..VectorMeta::default()
        });
        meta.displaced_to = Some((target, offset));
        self.vectors.mark_dirty(idx);
    }

    /// Resolve `(arr, idx)` through `:displaced-to` chains to `(root_arr, root_idx)`.
    #[inline]
    pub fn resolve_displaced(&self, mut arr: Value, mut idx: usize) -> (Value, usize) {
        if self.vector_meta.is_empty() {
            return (arr, idx);
        }
        for _ in 0..32 {
            let Some((sub, v_idx)) = arr.as_vector() else {
                break;
            };
            if sub == 9 {
                break;
            }
            let Some((target, off)) = self.vector_meta.get(&v_idx).and_then(|m| m.displaced_to)
            else {
                break;
            };
            arr = target;
            idx += off;
        }
        (arr, idx)
    }

    #[inline]
    pub fn get_char_at(&self, str_val: Value, idx: usize) -> Result<char, String> {
        let (target_val, target_idx) = self.resolve_displaced(str_val, idx);
        if let Some((_, v_idx)) = target_val.as_vector()
            && !self.vector_meta.is_empty()
            && let Some(chars) = self
                .vector_meta
                .get(&v_idx)
                .and_then(|m| m.string_chars.as_ref())
        {
            return chars
                .get(target_idx)
                .copied()
                .ok_or_else(|| "String index out of bounds".to_string());
        }
        self.with_str(target_val, |s| {
            let bytes = s.as_bytes();
            if target_idx < bytes.len()
                && bytes[target_idx] < 0x80
                && bytes[..target_idx].iter().all(|&b| b < 0x80)
            {
                Some(bytes[target_idx] as char)
            } else {
                s.chars().nth(target_idx)
            }
        })
        .flatten()
        .ok_or_else(|| "String index out of bounds".to_string())
    }

    fn set_char_at_direct(&mut self, str_val: Value, idx: usize, ch: char) -> Result<(), String> {
        let Some((1, v_idx)) = str_val.as_vector() else {
            return Err("Cannot mutate non-heap string".to_string());
        };
        if let Some(meta) = self.vector_meta.get_mut(&v_idx)
            && let Some(chars) = &mut meta.string_chars
        {
            if idx >= chars.len() {
                return Err("String index out of bounds".to_string());
            }
            chars[idx] = ch;
            self.sync_char_prefix(v_idx);
            return Ok(());
        }
        if let Some(s) = self.vectors.make_str_mut_at(v_idx as usize) {
            if ch.is_ascii()
                && idx < s.len()
                && s.as_bytes()[idx] < 0x80
                && s.as_bytes()[..idx].iter().all(|&b| b < 0x80)
            {
                let byte = [ch as u8];
                if let Ok(rep) = std::str::from_utf8(&byte) {
                    s.replace_range(idx..=idx, rep);
                }
                return Ok(());
            }
            let mut chars: Vec<char> = s.chars().collect();
            if idx >= chars.len() {
                return Err("String index out of bounds".to_string());
            }
            chars[idx] = ch;
            *s = chars.into_iter().collect();
            return Ok(());
        }
        Err("Expected mutable string".to_string())
    }

    pub fn set_char_at(&mut self, str_val: Value, idx: usize, ch: char) -> Result<(), String> {
        let (root_val, root_idx) = self.resolve_displaced(str_val, idx);
        self.set_char_at_direct(str_val, idx, ch)?;
        if root_val != str_val || root_idx != idx {
            let _ = self.set_char_at_direct(root_val, root_idx, ch);
        }
        Ok(())
    }

    /// Allocate a Common Lisp Hash Table (`(make-hash-table)`), encoded with `Tag::Vector` subtype `9`.
    pub fn alloc_hash_table(&mut self) -> Value {
        self.alloc_hash_table_with(HashTest::Eql, 0)
    }

    /// Allocate a Common Lisp Hash Table with explicit `:test` and initial `:size`.
    pub fn alloc_hash_table_with(&mut self, test: HashTest, size: usize) -> Value {
        let idx = if let Some(free_idx) = self.hash_table_free.pop() {
            let slot = &mut self.hash_tables[free_idx as usize];
            let needed = if size == 0 {
                0
            } else {
                ((size * 10) / 7 + 1).next_power_of_two().max(16)
            };
            if size == 0 || slot.buckets.len() >= needed {
                slot.test = test;
                slot.tombstones = 0;
            } else {
                *slot = LispHashTable::with_capacity_and_test(test, size);
            }
            self.hash_table_dirty.push(free_idx);
            free_idx
        } else {
            let idx = self.hash_tables.len() as u32;
            self.hash_tables
                .push(LispHashTable::with_capacity_and_test(test, size));
            idx
        };
        Value::from_vector(9, idx)
    }

    #[inline(always)]
    pub fn hash_table_id(&self, val: Value) -> Option<usize> {
        let (sub, idx) = val.as_vector()?;
        if sub == 9 { Some(idx as usize) } else { None }
    }

    /// True if `val` has canonical bitwise identity semantics for `EQL`/`EQUAL` hash lookup.
    #[inline]
    pub fn is_eq_immediate(val: Value) -> bool {
        matches!(val.tag(), Tag::Fixnum | Tag::Symbol | Tag::Char)
    }

    #[inline(always)]
    const fn mix64(mut x: u64) -> u64 {
        x = x.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        x ^= x >> 30;
        x = x.wrapping_mul(0xbf58_476d_1ce4_e5b9);
        x ^ (x >> 27)
    }

    fn hash_bytes(bytes: &[u8]) -> u64 {
        if let Some(short) = Value::from_short_str_bytes(bytes) {
            return Self::mix64(short.0);
        }
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for &b in bytes {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
        Self::mix64(h)
    }

    /// Compute canonical 64-bit hash for `key` under `test`.
    pub fn hash_key(&self, test: HashTest, key: Value) -> u64 {
        if matches!(test, HashTest::Eq) {
            return Self::mix64(key.0);
        }
        if !matches!(test, HashTest::Equalp) && Self::is_eq_immediate(key) {
            return Self::mix64(key.0);
        }
        self.hash_key_slow(test, key, 0)
    }

    fn hash_key_slow(&self, test: HashTest, key: Value, depth: usize) -> u64 {
        if depth > 64 {
            return 0x517c_c1b7_2722_0a95;
        }
        if matches!(test, HashTest::Equalp) {
            if let Some(ch) = key.as_char() {
                return Self::mix64(u64::from(ch.to_ascii_lowercase()));
            }
            if let Some(f) = self.get_real_f64(key) {
                let norm = if f == 0.0 { 0.0 } else { f };
                return Self::mix64(norm.to_bits() ^ 0xA5A5_5A5A);
            }
            if let Some((re, im)) = self.get_complex(key) {
                if self.get_real_f64(im) == Some(0.0) {
                    return self.hash_key_slow(test, re, depth + 1);
                }
                let h1 = self.hash_key_slow(test, re, depth + 1);
                let h2 = self.hash_key_slow(test, im, depth + 1);
                return Self::mix64(h1 ^ h2.rotate_left(17));
            }
            if let Some(h) = self.with_str(key, |s| {
                let mut h: u64 = 0xcbf2_9ce4_8422_2325;
                for b in s.bytes() {
                    h ^= u64::from(b.to_ascii_lowercase());
                    h = h.wrapping_mul(0x0100_0000_01b3);
                }
                Self::mix64(h)
            }) {
                return h;
            }
        }
        match key.tag() {
            Tag::Fixnum
            | Tag::Symbol
            | Tag::Char
            | Tag::Unbound
            | Tag::Function
            | Tag::Instance
            | Tag::ShortStr => Self::mix64(key.0),
            Tag::SingleFloat => {
                let f = key.as_f32().unwrap_or(0.0);
                Self::mix64(u64::from(f.to_bits()) ^ 0xF320_0001)
            }
            Tag::HeapNumber => {
                let Some((kind, idx)) = key.as_heap_number() else {
                    return Self::mix64(key.0);
                };
                match kind {
                    0 => {
                        let bits = self
                            .floats
                            .get(idx as usize)
                            .copied()
                            .unwrap_or(0.0)
                            .to_bits();
                        Self::mix64(bits ^ 0xF640_0002)
                    }
                    1 => {
                        let mut h: u64 = 0xB161_0003;
                        if let Some(b) = self.bignums.get(idx as usize) {
                            use std::hash::{Hash, Hasher};
                            let mut hasher = std::collections::hash_map::DefaultHasher::new();
                            b.hash(&mut hasher);
                            h = hasher.finish();
                        }
                        Self::mix64(h)
                    }
                    2 => {
                        let mut h: u64 = 0xAA71_0004;
                        if let Some((n, d)) = self.ratios.get(idx as usize) {
                            use std::hash::{Hash, Hasher};
                            let mut hasher = std::collections::hash_map::DefaultHasher::new();
                            n.hash(&mut hasher);
                            d.hash(&mut hasher);
                            h = hasher.finish();
                        }
                        Self::mix64(h)
                    }
                    3 => {
                        if let Some((re, im)) = self.complexes.get(idx as usize).copied() {
                            let h1 = self.hash_key_slow(test, re, depth + 1);
                            let h2 = self.hash_key_slow(test, im, depth + 1);
                            Self::mix64(h1 ^ h2.rotate_left(17))
                        } else {
                            Self::mix64(key.0)
                        }
                    }
                    _ => Self::mix64(key.0),
                }
            }
            Tag::Cons => {
                if !matches!(test, HashTest::Equal | HashTest::Equalp) {
                    return Self::mix64(key.0);
                }
                let Some(cid) = key.as_cons() else {
                    return Self::mix64(key.0);
                };
                let ha = self.hash_key_slow(test, self.conses.car(cid), depth + 1);
                let hd = self.hash_key_slow(test, self.conses.cdr(cid), depth + 1);
                Self::mix64(ha ^ hd.rotate_left(23) ^ 0xC0C5_0005)
            }
            Tag::Vector => {
                let Some((sub, idx)) = key.as_vector() else {
                    return Self::mix64(key.0);
                };
                if sub == 1 && matches!(test, HashTest::Equal) {
                    if let Some(s) = self.vectors.get(idx as usize).and_then(SpecializedVector::as_str) {
                        return Self::hash_bytes(s.as_bytes());
                    }
                } else if sub == 5 && matches!(test, HashTest::Equal | HashTest::Equalp) {
                    if let Some(SpecializedVector::U8(bits)) = self.vectors.get(idx as usize) {
                        return Self::hash_bytes(bits);
                    }
                } else if matches!(test, HashTest::Equalp)
                    && let Some(sv) = self.vectors.get(idx as usize)
                {
                    let mut h = 0x5EC7_0006_u64;
                    match sv {
                        SpecializedVector::General(items) => {
                            for &item in items.iter().take(16) {
                                h ^= self.hash_key_slow(test, item, depth + 1).rotate_left(7);
                                h = Self::mix64(h);
                            }
                            h ^= items.len() as u64;
                        }
                        SpecializedVector::GeneralSlice { .. } => {
                            if let Some(items) = self.vectors.general_at(idx as usize) {
                                for &item in items.iter().take(16) {
                                    h ^= self.hash_key_slow(test, item, depth + 1).rotate_left(7);
                                    h = Self::mix64(h);
                                }
                                h ^= items.len() as u64;
                            }
                        }
                        SpecializedVector::U8(bytes) => return Self::hash_bytes(bytes),
                        _ => {}
                    }
                    return Self::mix64(h);
                }
                Self::mix64(key.0)
            }
        }
    }

    /// Compare two keys according to `test`.
    #[inline]
    pub fn keys_match(&self, test: HashTest, a: Value, b: Value) -> bool {
        if a == b {
            return true;
        }
        if matches!(test, HashTest::Eq) {
            return false;
        }
        if !matches!(test, HashTest::Equalp) && Self::is_eq_immediate(a) && Self::is_eq_immediate(b)
        {
            return false;
        }
        self.keys_match_slow(test, a, b, 0)
    }

    fn f64_eq_rational(f: f64, num: &BigInt, den: &BigInt) -> bool {
        if !f.is_finite() {
            return false;
        }
        if f == 0.0 {
            return num.is_zero();
        }
        let bits = f.to_bits();
        let neg = (bits >> 63) != 0;
        if neg != num.is_negative() {
            return false;
        }
        let exp_bits = ((bits >> 52) & 0x7ff) as i32;
        let mant = bits & ((1_u64 << 52) - 1);
        let (sig, exp) = if exp_bits == 0 {
            (mant, -1074_i32)
        } else {
            (mant | (1_u64 << 52), exp_bits - 1075)
        };
        let mut m_big = BigInt::from_u64(sig);
        if neg {
            m_big = m_big.neg();
        }
        if exp >= 0 {
            den.is_one() && *num == m_big.shl_bits(exp as u32)
        } else {
            let shift = (-exp) as u32;
            num.shl_bits(shift) == m_big.mul(den)
        }
    }

    fn keys_match_slow(&self, test: HashTest, a: Value, b: Value, depth: usize) -> bool {
        if a == b {
            return true;
        }
        if depth > 64 {
            return false;
        }
        match test {
            HashTest::Eq => false,
            HashTest::Eql => self.eql_heap_numbers(a, b),
            HashTest::Equal => {
                if self.eql_heap_numbers(a, b) {
                    return true;
                }
                if let (Some(sa), Some(sb)) = (a.as_vector(), b.as_vector()) {
                    if sa.0 == 5 && sb.0 == 5 {
                        if let (Some(SpecializedVector::U8(ba)), Some(SpecializedVector::U8(bb))) = (
                            self.vectors.get(sa.1 as usize),
                            self.vectors.get(sb.1 as usize),
                        ) {
                            return ba == bb;
                        }
                    }
                }
                if let Some(eq) =
                    self.with_str(a, |sa| self.with_str(b, |sb| sa == sb).unwrap_or(false))
                {
                    return eq;
                }
                if let (Some(ca), Some(cb)) = (a.as_cons(), b.as_cons()) {
                    return self.keys_match_slow(
                        test,
                        self.conses.car(ca),
                        self.conses.car(cb),
                        depth + 1,
                    ) && self.keys_match_slow(
                        test,
                        self.conses.cdr(ca),
                        self.conses.cdr(cb),
                        depth + 1,
                    );
                }
                false
            }
            HashTest::Equalp => {
                if let (Some(ca), Some(cb)) = (a.as_char(), b.as_char()) {
                    return ca.eq_ignore_ascii_case(&cb) || ca.to_lowercase().eq(cb.to_lowercase());
                }
                if let (Some(fa), Some(fb)) = (self.get_real_f64(a), self.get_real_f64(b)) {
                    let ra = self.get_rational_big(a);
                    let rb = self.get_rational_big(b);
                    return match (ra, rb) {
                        (Some((na, da)), Some((nb, db))) => na == nb && da == db,
                        (Some((na, da)), None) => Self::f64_eq_rational(fb, &na, &da),
                        (None, Some((nb, db))) => Self::f64_eq_rational(fa, &nb, &db),
                        (None, None) => fa == fb,
                    };
                }
                if let (Some((ra, ia)), Some((rb, ib))) = (self.get_complex(a), self.get_complex(b))
                {
                    return self.keys_match_slow(test, ra, rb, depth + 1)
                        && self.keys_match_slow(test, ia, ib, depth + 1);
                }
                if let Some((ra, ia)) = self.get_complex(a) {
                    return self.get_real_f64(ia) == Some(0.0)
                        && self.keys_match_slow(test, ra, b, depth + 1);
                }
                if let Some((rb, ib)) = self.get_complex(b) {
                    return self.get_real_f64(ib) == Some(0.0)
                        && self.keys_match_slow(test, a, rb, depth + 1);
                }
                if let Some(eq) = self.with_str(a, |sa| {
                    self.with_str(b, |sb| sa.eq_ignore_ascii_case(sb))
                        .unwrap_or(false)
                }) {
                    return eq;
                }
                if let (Some(ca), Some(cb)) = (a.as_cons(), b.as_cons()) {
                    return self.keys_match_slow(
                        test,
                        self.conses.car(ca),
                        self.conses.car(cb),
                        depth + 1,
                    ) && self.keys_match_slow(
                        test,
                        self.conses.cdr(ca),
                        self.conses.cdr(cb),
                        depth + 1,
                    );
                }
                if let (Some((sa, ia)), Some((sb, ib))) = (a.as_vector(), b.as_vector())
                    && sa != 9
                    && sb != 9
                    && let (Some(va), Some(vb)) =
                        (self.vectors.get(ia as usize), self.vectors.get(ib as usize))
                {
                    return match (va, vb) {
                        (SpecializedVector::General(ea), SpecializedVector::General(eb)) => {
                            ea.len() == eb.len()
                                && ea
                                    .iter()
                                    .zip(eb.iter())
                                    .all(|(&xa, &xb)| self.keys_match_slow(test, xa, xb, depth + 1))
                        }
                        (
                            SpecializedVector::General(_) | SpecializedVector::GeneralSlice { .. },
                            SpecializedVector::General(_) | SpecializedVector::GeneralSlice { .. },
                        ) => {
                            if let (Some(ea), Some(eb)) = (
                                self.vectors.general_at(ia as usize),
                                self.vectors.general_at(ib as usize),
                            ) {
                                ea.len() == eb.len()
                                    && ea.iter().zip(eb.iter()).all(|(&xa, &xb)| {
                                        self.keys_match_slow(test, xa, xb, depth + 1)
                                    })
                            } else {
                                false
                            }
                        }
                        (SpecializedVector::U8(ea), SpecializedVector::U8(eb)) => ea == eb,
                        (SpecializedVector::I32(ea), SpecializedVector::I32(eb)) => ea == eb,
                        (SpecializedVector::F64(ea), SpecializedVector::F64(eb)) => ea == eb,
                        _ => false,
                    };
                }
                false
            }
        }
    }

    fn eql_heap_numbers(&self, a: Value, b: Value) -> bool {
        if let (Some(fa), Some(fb)) = (a.as_f32(), b.as_f32()) {
            return fa.to_bits() == fb.to_bits();
        }
        let (Some((ka, ia)), Some((kb, ib))) = (a.as_heap_number(), b.as_heap_number()) else {
            return false;
        };
        if ka != kb {
            return false;
        }
        match ka {
            0 => {
                self.floats.get(ia as usize).map(|f| f.to_bits())
                    == self.floats.get(ib as usize).map(|f| f.to_bits())
            }
            1 => self.bignums.get(ia as usize) == self.bignums.get(ib as usize),
            2 => self.ratios.get(ia as usize) == self.ratios.get(ib as usize),
            3 => {
                if let (Some((ra, xa)), Some((rb, xb))) = (
                    self.complexes.get(ia as usize).copied(),
                    self.complexes.get(ib as usize).copied(),
                ) {
                    (ra == rb || self.eql_heap_numbers(ra, rb))
                        && (xa == xb || self.eql_heap_numbers(xa, xb))
                } else {
                    false
                }
            }
            _ => false,
        }
    }

    #[inline]
    fn hash_table_probe(&self, ht_id: usize, key: Value) -> (u64, Option<(usize, usize)>) {
        let ht = &self.hash_tables[ht_id];
        let hash = self.hash_key(ht.test, key);
        if ht.buckets.is_empty() {
            return (hash, None);
        }
        let mask = ht.buckets.len() - 1;
        let mut slot = (hash as usize) & mask;
        loop {
            let b = ht.buckets[slot];
            if b == 0 {
                return (hash, None);
            }
            if b != u32::MAX {
                let e_idx = (b - 1) as usize;
                let entry = &ht.entries[e_idx];
                if entry.hash == hash && self.keys_match(ht.test, entry.key, key) {
                    return (hash, Some((slot, e_idx)));
                }
            }
            slot = (slot + 1) & mask;
        }
    }

    /// Look up `key` in hash table `ht_id` in O(1) expected time.
    #[inline]
    pub fn hash_table_get(&self, ht_id: usize, key: Value) -> Option<Value> {
        let (_, found) = self.hash_table_probe(ht_id, key);
        found.map(|(_, e_idx)| self.hash_tables[ht_id].entries[e_idx].val)
    }

    fn hash_table_insert_slot(ht: &mut LispHashTable, hash: u64, key: Value, val: Value) {
        if ht.buckets.is_empty()
            || (ht.entries.len() + ht.tombstones + 1) * 4 >= ht.buckets.len() * 3
        {
            let cur = ht.buckets.len();
            let next_cap = if cur == 0 {
                16
            } else if cur <= 65_536 {
                cur * 4
            } else {
                cur * 2
            };
            ht.rehash(next_cap);
        }
        let e_idx = ht.entries.len();
        ht.entries.push(HtEntry { hash, key, val });
        let mask = ht.buckets.len() - 1;
        let mut slot = (hash as usize) & mask;
        loop {
            let b = ht.buckets[slot];
            if b == 0 || b == u32::MAX {
                if b == u32::MAX {
                    ht.tombstones -= 1;
                }
                ht.buckets[slot] = (e_idx + 1) as u32;
                break;
            }
            slot = (slot + 1) & mask;
        }
    }

    /// Insert or overwrite `(key, new_val)` in hash table `ht_id` in O(1) expected time.
    #[inline]
    pub fn hash_table_set(&mut self, ht_id: usize, key: Value, new_val: Value) {
        let (hash, found) = self.hash_table_probe(ht_id, key);
        let ht = &mut self.hash_tables[ht_id];
        if let Some((_, e_idx)) = found {
            ht.entries[e_idx].val = new_val;
        } else {
            Self::hash_table_insert_slot(ht, hash, key, new_val);
            self.hash_table_dirty.push(ht_id as u32);
        }
    }

    /// Insert `(key, val)` into hash table `ht_id` only if `key` is not yet present.
    #[inline]
    pub fn hash_table_insert_if_absent(&mut self, ht_id: usize, key: Value, val: Value) {
        let (hash, found) = self.hash_table_probe(ht_id, key);
        if found.is_none() {
            Self::hash_table_insert_slot(&mut self.hash_tables[ht_id], hash, key, val);
            self.hash_table_dirty.push(ht_id as u32);
        }
    }

    /// Increment integer count stored under `key` in hash table `ht_id`, initializing to `1`.
    #[inline]
    pub fn hash_table_inc(&mut self, ht_id: usize, key: Value) {
        let (hash, found) = self.hash_table_probe(ht_id, key);
        let ht = &mut self.hash_tables[ht_id];
        if let Some((_, e_idx)) = found {
            let next = ht.entries[e_idx].val.as_fixnum().unwrap_or(0) + 1;
            ht.entries[e_idx].val = Value::from_fixnum(next);
        } else {
            Self::hash_table_insert_slot(ht, hash, key, Value::from_fixnum(1));
            self.hash_table_dirty.push(ht_id as u32);
        }
    }

    /// Remove `key` from hash table `ht_id` in O(1) expected time, returning `true` if removed.
    #[inline]
    pub fn hash_table_rem(&mut self, ht_id: usize, key: Value) -> bool {
        let (_, found) = self.hash_table_probe(ht_id, key);
        let Some((bucket_slot, e_idx)) = found else {
            return false;
        };
        let ht = &mut self.hash_tables[ht_id];
        ht.buckets[bucket_slot] = u32::MAX;
        ht.tombstones += 1;
        let last_idx = ht.entries.len() - 1;
        ht.entries.swap_remove(e_idx);
        self.hash_table_dirty.push(ht_id as u32);
        if e_idx != last_idx {
            let moved_hash = ht.entries[e_idx].hash;
            let mask = ht.buckets.len() - 1;
            let mut slot = (moved_hash as usize) & mask;
            let target = (last_idx + 1) as u32;
            while ht.buckets[slot] != target {
                slot = (slot + 1) & mask;
            }
            ht.buckets[slot] = (e_idx + 1) as u32;
        }
        true
    }

    /// Allocate a zero-copy FFI-ready `f64` vector (`(simple-array double-float (*))`).
    pub fn alloc_f64_vector(&mut self, elems: Vec<f64>) -> Value {
        let idx = self.vectors.alloc(SpecializedVector::F64(elems));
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
    #[allow(clippy::needless_pass_by_value)]
    pub fn alloc_instance(&mut self, class_id: crate::value::ClassId, slots: Vec<Value>) -> Value {
        self.alloc_instance_slice(class_id, &slots)
    }

    pub fn alloc_instance_slice(
        &mut self,
        class_id: crate::value::ClassId,
        slots: &[Value],
    ) -> Value {
        let idx = if let Some(free_idx) = self.instance_free.pop() {
            self.instances.set_slice(free_idx as usize, slots);
            self.instance_dirty.push(free_idx);
            free_idx
        } else {
            self.instances.push(slots)
        };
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

    pub fn copy_instance(&mut self, val: Value) -> Option<Value> {
        let (class_id, idx) = val.as_instance()?;
        let cloned = self.instances.get(idx as usize)?.to_vec();
        Some(self.alloc_instance_slice(class_id, &cloned))
    }

    /// Allocate an `f64` (`double-float`) on the number arena.
    pub fn alloc_f64(&mut self, f: f64) -> Value {
        let idx = if let Some(free_idx) = self.float_free.pop() {
            self.floats[free_idx as usize] = f;
            free_idx
        } else {
            let idx = self.floats.len() as u32;
            self.floats.push(f);
            idx
        };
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
            self.alloc_bigint(BigInt::from_i128(n))
        }
    }

    /// Allocate an arbitrary-precision `BigInt`, unboxing to immediate `Fixnum`
    /// whenever it fits in 61 signed bits.
    pub fn alloc_bigint(&mut self, n: BigInt) -> Value {
        if let Some(small) = n.to_i64()
            && (Value::MOST_NEGATIVE_FIXNUM..=Value::MOST_POSITIVE_FIXNUM).contains(&small)
        {
            Value::from_fixnum(small)
        } else {
            let idx = if let Some(free_idx) = self.bignum_free.pop() {
                self.bignums[free_idx as usize] = n;
                free_idx
            } else {
                let idx = self.bignums.len() as u32;
                self.bignums.push(n);
                idx
            };
            Value::from_heap_number(1, idx)
        }
    }

    /// Extract an exact integer (`Fixnum` or `Bignum`) as `i128` if it fits.
    pub fn get_int(&self, val: Value) -> Option<i128> {
        if let Some(n) = val.as_fixnum() {
            return Some(n as i128);
        }
        let (kind, idx) = val.as_heap_number()?;
        if kind == 1 {
            self.bignums.get(idx as usize).and_then(BigInt::to_i128)
        } else {
            None
        }
    }

    /// Extract any exact integer (`Fixnum` or `Bignum`) as an arbitrary-precision `BigInt`.
    pub fn get_bigint(&self, val: Value) -> Option<BigInt> {
        if let Some(n) = val.as_fixnum() {
            return Some(BigInt::from_i64(n));
        }
        let (kind, idx) = val.as_heap_number()?;
        if kind == 1 {
            self.bignums.get(idx as usize).cloned()
        } else {
            None
        }
    }

    /// Return `true` if `val` is any `INTEGER` (`Fixnum` or `Bignum`).
    #[inline]
    pub fn is_integer(&self, val: Value) -> bool {
        val.is_fixnum() || val.as_heap_number().is_some_and(|(kind, _)| kind == 1)
    }

    /// Return `true` if `val` is any `RATIONAL` (`Fixnum`, `Bignum`, or `Ratio`).
    #[inline]
    pub fn is_rational(&self, val: Value) -> bool {
        val.is_fixnum()
            || val
                .as_heap_number()
                .is_some_and(|(kind, _)| kind == 1 || kind == 2)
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
    pub fn alloc_ratio(&mut self, num: i128, den: i128) -> Result<Value, String> {
        self.alloc_ratio_big(BigInt::from_i128(num), BigInt::from_i128(den))
    }

    /// Allocate an exact arbitrary-precision `Ratio` (`num/den`), automatically reducing by `gcd`
    /// and demoting to `Fixnum`/`Bignum` when `den == 1`.
    pub fn alloc_ratio_big(&mut self, mut num: BigInt, mut den: BigInt) -> Result<Value, String> {
        if den.is_zero() {
            return Err("DIVISION-BY-ZERO".to_string());
        }
        if num.is_zero() {
            return Ok(Value::from_fixnum(0));
        }
        if den.is_negative() {
            num = num.neg();
            den = den.neg();
        }
        let g = num.gcd(&den);
        if !g.is_one() {
            let (nq, _) = num.div_rem(&g).expect("gcd > 0");
            let (dq, _) = den.div_rem(&g).expect("gcd > 0");
            num = nq;
            den = dq;
        }
        if den.is_one() {
            Ok(self.alloc_bigint(num))
        } else {
            let idx = if let Some(free_idx) = self.ratio_free.pop() {
                self.ratios[free_idx as usize] = (num, den);
                free_idx
            } else {
                let idx = self.ratios.len() as u32;
                self.ratios.push((num, den));
                idx
            };
            Ok(Value::from_heap_number(2, idx))
        }
    }

    pub fn get_ratio(&self, val: Value) -> Option<(i128, i128)> {
        let (kind, idx) = val.as_heap_number()?;
        if kind == 2 {
            let (n, d) = self.ratios.get(idx as usize)?;
            Some((n.to_i128()?, d.to_i128()?))
        } else {
            None
        }
    }

    pub fn get_ratio_big(&self, val: Value) -> Option<(BigInt, BigInt)> {
        let (kind, idx) = val.as_heap_number()?;
        if kind == 2 {
            self.ratios.get(idx as usize).cloned()
        } else {
            None
        }
    }

    /// Extract any exact `Rational` (`Fixnum`, `Bignum`, or `Ratio`) as `(num, den)` if it fits in `i128`.
    pub fn get_rational(&self, val: Value) -> Option<(i128, i128)> {
        if let Some(n) = self.get_int(val) {
            Some((n, 1))
        } else {
            self.get_ratio(val)
        }
    }

    /// Extract any exact `Rational` (`Fixnum`, `Bignum`, or `Ratio`) as arbitrary-precision `(num, den)`.
    pub fn get_rational_big(&self, val: Value) -> Option<(BigInt, BigInt)> {
        if let Some(n) = self.get_bigint(val) {
            Some((n, BigInt::one()))
        } else {
            self.get_ratio_big(val)
        }
    }

    /// Convert any real number (`Float` or exact `Rational`) cleanly to IEEE-754 `f64`
    /// without `inf/inf = NaN` overflow on huge `BigInt` ratios.
    pub fn get_real_f64(&self, val: Value) -> Option<f64> {
        if let Some(f) = self.get_f64(val) {
            return Some(f);
        }
        if let Some((num, den)) = self.get_rational_big(val) {
            return Some(ratio_to_f64(&num, &den));
        }
        None
    }

    /// Allocate a `Complex` number (`#C(real imag)`).
    /// Per ANSI CL, a complex number with an exact rational imaginary part of `0`
    /// canonicalizes to its real part!
    pub fn alloc_complex(&mut self, real: Value, imag: Value) -> Value {
        let r_is_d = self.get_double_f64(real).is_some();
        let i_is_d = self.get_double_f64(imag).is_some();
        let r_is_f = real.as_f32().is_some();
        let i_is_f = imag.as_f32().is_some();
        let (real, imag) = if r_is_d || i_is_d {
            let rf = self.get_f64(real).unwrap_or(0.0);
            let imf = self.get_f64(imag).unwrap_or(0.0);
            (self.alloc_f64(rf), self.alloc_f64(imf))
        } else if r_is_f || i_is_f {
            let rf = self.get_f64(real).unwrap_or(0.0) as f32;
            let imf = self.get_f64(imag).unwrap_or(0.0) as f32;
            (Value::from_f32(rf), Value::from_f32(imf))
        } else {
            if self.get_int(imag) == Some(0) {
                return real;
            }
            (real, imag)
        };
        let idx = if let Some(free_idx) = self.complex_free.pop() {
            self.complexes[free_idx as usize] = (real, imag);
            free_idx
        } else {
            let idx = self.complexes.len() as u32;
            self.complexes.push((real, imag));
            idx
        };
        Value::from_heap_number(3, idx)
    }

    /// Allocate a weak pointer slot and return its index.
    pub fn alloc_weak_pointer_slot(&mut self, target: Value) -> u32 {
        if let Some(free_idx) = self.weak_pointer_free.pop() {
            self.weak_pointers[free_idx as usize] = Some(target);
            free_idx
        } else {
            let idx = self.weak_pointers.len() as u32;
            self.weak_pointers.push(Some(target));
            idx
        }
    }

    #[inline]
    pub fn weak_pointer_get(&self, slot: u32) -> Option<Value> {
        self.weak_pointers.get(slot as usize).copied().flatten()
    }

    /// Promote all nursery conses reachable from `roots` and heap containers into `old`.
    pub fn promote_nursery_all(&mut self, roots: &mut [&mut Value]) -> usize {
        if self.conses.nursery_len() == 0 {
            return 0;
        }
        let mut flat: Vec<Value> = Vec::with_capacity(roots.len() + 256);
        let ext_len = roots.len();
        for r in roots.iter() {
            flat.push(**r);
        }

        let vec_len = self.vectors.len();
        let mut vec_ranges: Vec<(usize, usize, usize)> = Vec::new();
        for i in 0..vec_len {
            if let SpecializedVector::General(elems) = &self.vectors[i]
                && elems.iter().any(|v| v.as_cons().is_some_and(|c| c.is_nursery))
            {
                let start = flat.len();
                flat.extend_from_slice(elems);
                vec_ranges.push((i, start, elems.len()));
            }
        }

        let mut meta_displaced: Vec<(u32, usize)> = Vec::new();
        for (&idx, meta) in &self.vector_meta {
            if let Some((disp, _)) = meta.displaced_to
                && disp.as_cons().is_some_and(|c| c.is_nursery)
            {
                meta_displaced.push((idx, flat.len()));
                flat.push(disp);
            }
        }

        let mut inst_ranges: Vec<(usize, usize, usize)> = Vec::new();
        for (i, slots) in self.instances.iter().enumerate() {
            if slots.iter().any(|v| v.as_cons().is_some_and(|c| c.is_nursery)) {
                let start = flat.len();
                flat.extend_from_slice(slots);
                inst_ranges.push((i, start, slots.len()));
            }
        }

        let mut ht_ranges: Vec<(usize, usize, usize)> = Vec::new();
        for (i, ht) in self.hash_tables.iter().enumerate() {
            if ht.entries.iter().any(|e| {
                e.key.as_cons().is_some_and(|c| c.is_nursery)
                    || e.val.as_cons().is_some_and(|c| c.is_nursery)
            }) {
                let start = flat.len();
                for e in &ht.entries {
                    flat.push(e.key);
                    flat.push(e.val);
                }
                ht_ranges.push((i, start, ht.entries.len()));
            }
        }

        let mut cx_indices: Vec<(usize, usize)> = Vec::new();
        for (i, &(re, im)) in self.complexes.iter().enumerate() {
            if re.as_cons().is_some_and(|c| c.is_nursery)
                || im.as_cons().is_some_and(|c| c.is_nursery)
            {
                let start = flat.len();
                flat.push(re);
                flat.push(im);
                cx_indices.push((i, start));
            }
        }

        let mut wp_indices: Vec<(usize, usize)> = Vec::new();
        for (i, wp) in self.weak_pointers.iter().enumerate() {
            if let Some(v) = *wp
                && v.as_cons().is_some_and(|c| c.is_nursery)
            {
                wp_indices.push((i, flat.len()));
                flat.push(v);
            }
        }

        let promoted = self.conses.collect_nursery(&mut flat);

        for (i, r) in roots.iter_mut().enumerate() {
            **r = flat[i];
        }
        debug_assert_eq!(ext_len, roots.len());
        for (v_idx, start, count) in vec_ranges {
            if let Some(SpecializedVector::General(elems)) = self.vectors.get_mut(v_idx) {
                elems.copy_from_slice(&flat[start..start + count]);
            }
        }
        for (idx, pos) in meta_displaced {
            if let Some(meta) = self.vector_meta.get_mut(&idx)
                && let Some((_, off)) = meta.displaced_to
            {
                meta.displaced_to = Some((flat[pos], off));
            }
        }
        for (i_idx, start, count) in inst_ranges {
            self.instances[i_idx].copy_from_slice(&flat[start..start + count]);
        }
        for (ht_idx, start, count) in ht_ranges {
            let mut keys_changed = false;
            let test = self.hash_tables[ht_idx].test;
            for j in 0..count {
                let new_k = flat[start + j * 2];
                let new_v = flat[start + j * 2 + 1];
                if self.hash_tables[ht_idx].entries[j].key != new_k {
                    keys_changed = true;
                }
                self.hash_tables[ht_idx].entries[j].key = new_k;
                self.hash_tables[ht_idx].entries[j].val = new_v;
            }
            if keys_changed {
                let mut new_hashes = Vec::with_capacity(count);
                for j in 0..count {
                    let k = self.hash_tables[ht_idx].entries[j].key;
                    new_hashes.push(self.hash_key(test, k));
                }
                for (j, h) in new_hashes.into_iter().enumerate() {
                    self.hash_tables[ht_idx].entries[j].hash = h;
                }
                self.hash_tables[ht_idx].rehash_existing();
                self.hash_table_dirty.push(ht_idx as u32);
            }
        }
        for (c_idx, start) in cx_indices {
            self.complexes[c_idx] = (flat[start], flat[start + 1]);
        }
        for (w_idx, pos) in wp_indices {
            self.weak_pointers[w_idx] = Some(flat[pos]);
        }

        promoted
    }

    pub fn new_mark_state(&self) -> HeapMarkState {
        HeapMarkState {
            cons_old: vec![0u64; self.conses.old.len().div_ceil(64)],
            vectors: vec![0u64; self.vectors.len().div_ceil(64)],
            floats: vec![0u64; self.floats.len().div_ceil(64)],
            bignums: vec![0u64; self.bignums.len().div_ceil(64)],
            ratios: vec![0u64; self.ratios.len().div_ceil(64)],
            complexes: vec![0u64; self.complexes.len().div_ceil(64)],
            instances: vec![0u64; self.instances.len().div_ceil(64)],
            hash_tables: vec![0u64; self.hash_tables.len().div_ceil(64)],
            weak_pointers: vec![0u64; self.weak_pointers.len().div_ceil(64)],
        }
    }

    /// Trace all heap objects reachable from `roots`, pushing newly discovered `Tag::Function`
    /// handles into `found_functions` so the VM can trace closure environments & chunks.
    pub fn mark_and_trace(
        &self,
        roots: &[Value],
        weak_pointer_cid: u32,
        marks: &mut HeapMarkState,
        found_functions: &mut Vec<Value>,
    ) {
        let mut worklist: Vec<Value> = roots.to_vec();
        while let Some(val) = worklist.pop() {
            match val.tag() {
                Tag::Cons => {
                    if let Some(cid) = val.as_cons()
                        && !cid.is_nursery
                        && (cid.index as usize) < self.conses.old.len()
                        && bitset_set(&mut marks.cons_old, cid.index as usize)
                    {
                        let cell = self.conses.old[cid.index as usize];
                        worklist.push(cell.car);
                        worklist.push(cell.cdr);
                    }
                }
                Tag::Vector => {
                    if let Some((sub, idx)) = val.as_vector() {
                        if sub == 9 {
                            if (idx as usize) < self.hash_tables.len()
                                && bitset_set(&mut marks.hash_tables, idx as usize)
                            {
                                for e in &self.hash_tables[idx as usize].entries {
                                    worklist.push(e.key);
                                    worklist.push(e.val);
                                }
                            }
                        } else if (idx as usize) < self.vectors.len()
                            && bitset_set(&mut marks.vectors, idx as usize)
                        {
                            match &self.vectors[idx as usize] {
                                SpecializedVector::General(elems) => {
                                    worklist.extend_from_slice(elems);
                                }
                                SpecializedVector::GeneralSlice {
                                    base_idx,
                                    start,
                                    len,
                                } => {
                                    let bi = *base_idx as usize;
                                    if bi < self.vectors.len() {
                                        bitset_set(&mut marks.vectors, bi);
                                        if let Some(SpecializedVector::General(elems)) =
                                            self.vectors.get(bi)
                                        {
                                            let s = *start as usize;
                                            let e = (s + (*len as usize)).min(elems.len());
                                            if s <= e {
                                                worklist.extend_from_slice(&elems[s..e]);
                                            }
                                        }
                                    }
                                }
                                SpecializedVector::StringSlice { base_idx, .. } => {
                                    worklist.push(Value::from_vector(1, *base_idx));
                                }
                                _ => {}
                            }
                            if let Some(meta) = self.vector_meta.get(&idx)
                                && let Some((disp, _)) = meta.displaced_to
                            {
                                worklist.push(disp);
                            }
                        }
                    }
                }
                Tag::Instance => {
                    if let Some((cid, idx)) = val.as_instance()
                        && (idx as usize) < self.instances.len()
                        && bitset_set(&mut marks.instances, idx as usize)
                    {
                        let slots = &self.instances[idx as usize];
                        if cid.0 == weak_pointer_cid {
                            if let Some(wp_idx) = slots.first().and_then(|v| v.as_fixnum())
                                && wp_idx >= 0
                                && (wp_idx as usize) < self.weak_pointers.len()
                            {
                                bitset_set(&mut marks.weak_pointers, wp_idx as usize);
                            }
                        } else {
                            worklist.extend_from_slice(slots);
                        }
                    }
                }
                Tag::HeapNumber => {
                    if let Some((kind, idx)) = val.as_heap_number() {
                        match kind {
                            0 => {
                                if (idx as usize) < self.floats.len() {
                                    bitset_set(&mut marks.floats, idx as usize);
                                }
                            }
                            1 => {
                                if (idx as usize) < self.bignums.len() {
                                    bitset_set(&mut marks.bignums, idx as usize);
                                }
                            }
                            2 => {
                                if (idx as usize) < self.ratios.len() {
                                    bitset_set(&mut marks.ratios, idx as usize);
                                }
                            }
                            3 => {
                                if (idx as usize) < self.complexes.len()
                                    && bitset_set(&mut marks.complexes, idx as usize)
                                {
                                    let (re, im) = self.complexes[idx as usize];
                                    worklist.push(re);
                                    worklist.push(im);
                                }
                            }
                            _ => {}
                        }
                    }
                }
                Tag::Function => found_functions.push(val),
                Tag::Fixnum
                | Tag::Symbol
                | Tag::Char
                | Tag::SingleFloat
                | Tag::ShortStr
                | Tag::Unbound => {}
            }
        }
    }

    pub fn is_marked(&self, val: Value, marks: &HeapMarkState) -> bool {
        match val.tag() {
            Tag::Cons => val.as_cons().is_some_and(|cid| {
                !cid.is_nursery && bitset_get(&marks.cons_old, cid.index as usize)
            }),
            Tag::Vector => val.as_vector().is_some_and(|(sub, idx)| {
                if sub == 9 {
                    bitset_get(&marks.hash_tables, idx as usize)
                } else {
                    bitset_get(&marks.vectors, idx as usize)
                }
            }),
            Tag::Instance => val
                .as_instance()
                .is_some_and(|(_, idx)| bitset_get(&marks.instances, idx as usize)),
            Tag::HeapNumber => val.as_heap_number().is_some_and(|(kind, idx)| match kind {
                0 => bitset_get(&marks.floats, idx as usize),
                1 => bitset_get(&marks.bignums, idx as usize),
                2 => bitset_get(&marks.ratios, idx as usize),
                3 => bitset_get(&marks.complexes, idx as usize),
                _ => true,
            }),
            Tag::Fixnum
            | Tag::Symbol
            | Tag::Char
            | Tag::SingleFloat
            | Tag::ShortStr
            | Tag::Unbound
            | Tag::Function => true,
        }
    }

    /// Clear dead weak pointers and sweep all unmarked arena slots into free-lists.
    pub fn sweep_unmarked(&mut self, marks: &HeapMarkState) -> HeapGcStats {
        let mut stats = HeapGcStats::default();

        // 1. Weak pointers: clear dead targets and reclaim dead weak-pointer slots
        let wp_len = self.weak_pointers.len();
        let mut wp_already_free = vec![false; wp_len];
        for &f in &self.weak_pointer_free {
            if (f as usize) < wp_len {
                wp_already_free[f as usize] = true;
            }
        }
        for (i, &was_free) in wp_already_free.iter().enumerate() {
            if was_free {
                continue;
            }
            if bitset_get(&marks.weak_pointers, i) {
                if let Some(target) = self.weak_pointers[i]
                    && !self.is_marked(target, marks)
                {
                    self.weak_pointers[i] = None;
                    stats.weak_pointers_cleared += 1;
                }
            } else {
                self.weak_pointers[i] = None;
                self.weak_pointer_free.push(i as u32);
            }
        }

        // 2. Old cons cells
        stats.conses_reclaimed = self.conses.sweep_unmarked_old(&marks.cons_old);

        // 3. Vectors & strings
        let swept_vecs = self.vectors.sweep_unmarked(&marks.vectors);
        for idx in &swept_vecs {
            self.vector_meta.remove(idx);
        }
        stats.vectors_reclaimed = swept_vecs.len();

        // 4. Floats, bignums, ratios, complexes, instances, hash tables
        stats.numbers_reclaimed += sweep_plain_arena(
            &mut self.floats,
            &mut self.float_free,
            &marks.floats,
            0.0,
        );
        stats.numbers_reclaimed += sweep_plain_arena(
            &mut self.bignums,
            &mut self.bignum_free,
            &marks.bignums,
            BigInt::zero(),
        );
        stats.numbers_reclaimed += sweep_plain_arena_with(
            &mut self.ratios,
            &mut self.ratio_free,
            &marks.ratios,
            || (BigInt::zero(), BigInt::one()),
        );
        stats.numbers_reclaimed += sweep_plain_arena(
            &mut self.complexes,
            &mut self.complex_free,
            &marks.complexes,
            (Value::NIL, Value::NIL),
        );
        let old_free_len = self.instance_free.len();
        let mut reclaimed_inst = 0usize;
        let mut free_set = vec![false; self.instances.len()];
        for &f in &self.instance_free {
            if let Some(slot) = free_set.get_mut(f as usize) {
                *slot = true;
            }
        }
        for (i, &is_free) in free_set.iter().enumerate() {
            if !is_free && !bitset_get(&marks.instances, i) {
                self.instances.clear_slot(i);
                self.instance_free.push(i as u32);
                reclaimed_inst += 1;
            }
        }
        stats.instances_reclaimed = reclaimed_inst;
        if self.instance_free.len() > old_free_len {
            self.instance_dirty
                .extend_from_slice(&self.instance_free[old_free_len..]);
        }
        let old_ht_free = self.hash_table_free.len();
        stats.hash_tables_reclaimed = sweep_plain_arena_in_place(
            &mut self.hash_tables,
            &mut self.hash_table_free,
            &marks.hash_tables,
            LispHashTable::reset_for_pool,
        );
        if self.hash_table_free.len() > old_ht_free {
            self.hash_table_dirty
                .extend_from_slice(&self.hash_table_free[old_ht_free..]);
        }

        stats
    }

    pub fn live_counts(&self) -> HeapLiveCounts {
        HeapLiveCounts {
            cons_nursery: self.conses.nursery_len(),
            cons_old: self.conses.old_len(),
            vectors: self.vectors.live_len(),
            floats: self.floats.len().saturating_sub(self.float_free.len()),
            bignums: self.bignums.len().saturating_sub(self.bignum_free.len()),
            ratios: self.ratios.len().saturating_sub(self.ratio_free.len()),
            complexes: self.complexes.len().saturating_sub(self.complex_free.len()),
            instances: self.instances.len().saturating_sub(self.instance_free.len()),
            hash_tables: self
                .hash_tables
                .len()
                .saturating_sub(self.hash_table_free.len()),
            weak_pointers: self
                .weak_pointers
                .len()
                .saturating_sub(self.weak_pointer_free.len()),
            minor_gc_count: self.conses.minor_gc_count,
            major_gc_count: self.conses.major_gc_count,
            total_cons_allocated: self.conses.total_cons_allocated,
        }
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

    /// Append `PRINC` representation of `val` directly into `out`.
    #[inline]
    pub fn princ_into(&self, val: Value, out: &mut String) {
        self.fmt_value(val, out, false, 0);
    }

    /// Append `PRIN1` representation of `val` directly into `out`.
    #[inline]
    pub fn prin1_into(&self, val: Value, out: &mut String) {
        self.fmt_value(val, out, true, 0);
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
                if readably && self.symbols.is_keyword(sym) {
                    out.push(':');
                } else if readably && self.symbols.is_uninterned(sym) {
                    out.push_str("#:");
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
                        ' ' => out.push_str("#\\ "),
                        '\n' => out.push_str("#\\Newline"),
                        '\t' => out.push_str("#\\Tab"),
                        '\x08' => out.push_str("#\\Backspace"),
                        '\x0c' => out.push_str("#\\Page"),
                        '\r' => out.push_str("#\\Return"),
                        '\x7f' => out.push_str("#\\Rubout"),
                        '\0' => out.push_str("#\\Nul"),
                        c if c.is_control() => {
                            use fmt::Write;
                            let _ = write!(out, "#\\U+{:04X}", c as u32);
                        }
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
                            .map_or(0, LispHashTable::len);
                        let _ = write!(out, "#<HASH-TABLE :COUNT {count}>");
                        return;
                    }
                    match &self.vectors[idx as usize] {
                        SpecializedVector::General(_) | SpecializedVector::GeneralSlice { .. } => {
                            let items = self.vectors.general_at(idx as usize).unwrap_or(&[]);
                            let limit = self
                                .vector_meta
                                .get(&idx)
                                .and_then(|m| m.fill_pointer)
                                .map_or(items.len(), |fp| fp.min(items.len()));
                            out.push_str("#(");
                            for (i, &item) in items[..limit].iter().enumerate() {
                                if i > 0 {
                                    out.push(' ');
                                }
                                self.fmt_value(item, out, readably, depth + 1);
                            }
                            out.push(')');
                        }
                        SpecializedVector::F64(items) => {
                            let limit = self
                                .vector_meta
                                .get(&idx)
                                .and_then(|m| m.fill_pointer)
                                .map_or(items.len(), |fp| fp.min(items.len()));
                            out.push_str("#(");
                            for (i, &f) in items[..limit].iter().enumerate() {
                                if i > 0 {
                                    out.push(' ');
                                }
                                use fmt::Write;
                                if f.fract() == 0.0 {
                                    let _ = write!(out, "{f:.1}");
                                } else {
                                    let _ = write!(out, "{f}");
                                }
                            }
                            out.push(')');
                        }
                        SpecializedVector::I32(items) => {
                            let limit = self
                                .vector_meta
                                .get(&idx)
                                .and_then(|m| m.fill_pointer)
                                .map_or(items.len(), |fp| fp.min(items.len()));
                            out.push_str("#(");
                            for (i, &n) in items[..limit].iter().enumerate() {
                                if i > 0 {
                                    out.push(' ');
                                }
                                use fmt::Write;
                                let _ = write!(out, "{n}");
                            }
                            out.push(')');
                        }
                        SpecializedVector::U8(items) => {
                            let limit = self
                                .vector_meta
                                .get(&idx)
                                .and_then(|m| m.fill_pointer)
                                .map_or(items.len(), |fp| fp.min(items.len()));
                            if sub == 5 {
                                out.push_str("#*");
                                for &b in &items[..limit] {
                                    out.push(if b == 0 { '0' } else { '1' });
                                }
                            } else {
                                out.push_str("#(");
                                for (i, &n) in items[..limit].iter().enumerate() {
                                    if i > 0 {
                                        out.push(' ');
                                    }
                                    use fmt::Write;
                                    let _ = write!(out, "{n}");
                                }
                                out.push(')');
                            }
                        }
                        SpecializedVector::String(_) | SpecializedVector::StringSlice { .. } => {
                            unreachable!("Handled by get_str({sub})")
                        }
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
                } else if let Some(n) = self.get_bigint(val) {
                    let _ = write!(out, "{n}");
                } else if let Some((num, den)) = self.get_ratio_big(val) {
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

#[derive(Clone, Debug, Default)]
pub struct HeapMarkState {
    pub cons_old: Vec<u64>,
    pub vectors: Vec<u64>,
    pub floats: Vec<u64>,
    pub bignums: Vec<u64>,
    pub ratios: Vec<u64>,
    pub complexes: Vec<u64>,
    pub instances: Vec<u64>,
    pub hash_tables: Vec<u64>,
    pub weak_pointers: Vec<u64>,
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct HeapGcStats {
    pub conses_reclaimed: usize,
    pub vectors_reclaimed: usize,
    pub numbers_reclaimed: usize,
    pub instances_reclaimed: usize,
    pub hash_tables_reclaimed: usize,
    pub weak_pointers_cleared: usize,
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct HeapLiveCounts {
    pub cons_nursery: usize,
    pub cons_old: usize,
    pub vectors: usize,
    pub floats: usize,
    pub bignums: usize,
    pub ratios: usize,
    pub complexes: usize,
    pub instances: usize,
    pub hash_tables: usize,
    pub weak_pointers: usize,
    pub minor_gc_count: u64,
    pub major_gc_count: u64,
    pub total_cons_allocated: u64,
}

#[inline]
fn bitset_get(bits: &[u64], idx: usize) -> bool {
    bits.get(idx / 64)
        .is_some_and(|w| (w & (1u64 << (idx % 64))) != 0)
}

#[inline]
fn bitset_set(bits: &mut [u64], idx: usize) -> bool {
    let word = idx / 64;
    let mask = 1u64 << (idx % 64);
    let was = (bits[word] & mask) != 0;
    bits[word] |= mask;
    !was
}

fn sweep_plain_arena<T: Clone>(
    arena: &mut [T],
    free: &mut Vec<u32>,
    marked: &[u64],
    sentinel: T,
) -> usize {
    sweep_plain_arena_with(arena, free, marked, || sentinel.clone())
}

fn sweep_plain_arena_in_place<T>(
    arena: &mut [T],
    free: &mut Vec<u32>,
    marked: &[u64],
    mut reset_slot: impl FnMut(&mut T),
) -> usize {
    let len = arena.len();
    let mut already_free = vec![false; len];
    for &f in free.iter() {
        if (f as usize) < len {
            already_free[f as usize] = true;
        }
    }
    let mut reclaimed = 0usize;
    for (i, slot) in arena.iter_mut().enumerate() {
        if already_free[i] {
            continue;
        }
        if !bitset_get(marked, i) {
            reset_slot(slot);
            free.push(i as u32);
            reclaimed += 1;
        }
    }
    reclaimed
}

fn sweep_plain_arena_with<T>(
    arena: &mut [T],
    free: &mut Vec<u32>,
    marked: &[u64],
    mut make_sentinel: impl FnMut() -> T,
) -> usize {
    let len = arena.len();
    let mut already_free = vec![false; len];
    for &f in free.iter() {
        if (f as usize) < len {
            already_free[f as usize] = true;
        }
    }
    let mut reclaimed = 0usize;
    for (i, slot) in arena.iter_mut().enumerate() {
        if already_free[i] {
            continue;
        }
        if !bitset_get(marked, i) {
            *slot = make_sentinel();
            free.push(i as u32);
            reclaimed += 1;
        }
    }
    reclaimed
}

#[cfg(test)]
mod tests {
    use super::*;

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
        heap.symbols.set_val(sym_id, Value::from_fixnum(42));

        // Take a snapshot before speculative agent mutation
        let snap = heap.snapshot();

        // Mutate global state & allocate garbage in the speculative branch
        heap.symbols.set_val(sym_id, Value::from_fixnum(9999));
        let _garbage = heap.list(&[Value::from_fixnum(1), Value::from_fixnum(2)]);
        assert_eq!(heap.symbols.val(sym_id), Value::from_fixnum(9999));

        // Rollback in < 1ms!
        heap.rollback(snap);
        assert_eq!(heap.symbols.val(sym_id), Value::from_fixnum(42));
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
}
