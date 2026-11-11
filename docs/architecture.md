# RUCL Technical Architecture (`docs/architecture.md`)

## 1. 64-Bit Tagged `Value(u64)` Layout

Every Lisp value is represented as a single 64-bit word (`#[repr(transparent)] pub struct Value(pub u64)`).
It implements `Copy`, `Clone`, `PartialEq`, `Eq`, `Hash`, `Send`, and `Sync` in **100% safe Rust**.

We use a **low-4-bit tag** for fast immediate arithmetic and bitmasking (on 64-bit CPUs, bitwise AND with `0xF` takes 1 cycle):

| Low 4 Bits | Type | Payload (Upper 60 Bits) | Heap Alloc? | Notes |
| :--- | :--- | :--- | :---: | :--- |
| `0000` (`0x0`) | `Fixnum` (even) | 60-bit signed integer (`val >> 3`, tag uses low 3 bits `000`) | **No** | Addition/subtraction works directly on tagged `u64` without shifting! |
| `1000` (`0x8`) | `Fixnum` (odd) | Same 60-bit signed integer (`tag & 0b111 == 0`) | **No** | Range: $-2^{60}$ to $2^{60}-1$ |
| `0001` (`0x1`) | `Cons` | `u32` index into `ConsArena` (bit 32 = Nursery flag!) | 16-byte slot | Bit 32 (`1 << 36`) distinguishes Nursery vs. Old Gen in 1 cycle! |
| `0010` (`0x2`) | `Symbol` | `u32` index into global `SymbolTable` | Interned once | `(eq sym1 sym2)` is `v1.0 == v2.0` (`Nil` = Symbol 0, `T` = Symbol 1) |
| `0011` (`0x3`) | `Immediate` | Subtag (4 bits): `Char` (Unicode 21-bit), `SingleFloat` (`f32`), `ShortStr` (up to 6 UTF-8 bytes), `Unbound` | **No** | Short strings `<= 6` bytes never touch the heap! |
| `0100` (`0x4`) | `Vector / String` | `u32` index into `VectorArena` / `StringArena` + 8-bit element type tag | Typed Arena | Supports specialized `f64`, `f32`, `i32`, `u8`, and general `Value` vectors |
| `0101` (`0x5`) | `Closure / Func` | `u32` index into `FunctionArena` (Bytecode, Native JIT, or Builtin ID) | Typed Arena | Direct function table call without pointer indirection |
| `0110` (`0x6`) | `Instance / Struct` | `u32` index into `InstanceArena` + `u24` `ClassId` inline! | Typed Arena | Inline `ClassId` inside `Value` enables **1-cycle CLOS type checks & PIC dispatch!** |
| `0111` (`0x7`) | `NumberHeap` | `u32` index into `NumberArena` (`DoubleFloat`, `Bignum`, `Ratio`, `Complex`) | Typed Arena | Full ANSI numerical tower |

> **Breakthrough Detail — Inline `ClassId` inside Instance `Value`:**
> Notice tag `0110`: because an `InstanceId` only needs 32 bits (4 billion instances), we pack a **24-bit `ClassId` (16 million classes/structs) directly inside the 64-bit `Value` handle**!
> That means checking `(typep x 'my-struct)` or dispatching a CLOS generic function **does not even have to dereference memory to read the object's class header!**

---

## 2. Two-Generation Contiguous Vector Arenas (`ConsArena`)

```rust
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Cons {
    pub car: Value,
    pub cdr: Value,
} // 16 bytes
```

1. **L2-Cache Nursery (`nursery: Vec<Cons>`, capacity = 131,072 cells = 2 MB):**
   - `cons(car, cdr)` is an unconditional `self.nursery.push(Cons { car, cdr })` returning a `Value` with the Nursery bit set.
   - Zero branches on free-lists, zero reference-count traffic.
2. **Old Generation (`old: Vec<Cons>` + `marked: Vec<u64>` bitset):**
   - When `nursery` reaches capacity, roots on the VM register stack are scanned; surviving nursery cells (<5%) are copied to `old` and `nursery.clear()` resets the nursery in $O(1)$.
   - `rplaca` / `rplacd` on an `old` cons cell that stores a `nursery` cons cell records the `old` index in a tiny `remembered_set: Vec<u32>` write barrier (3 instructions).
3. **1-Millisecond Snapshot / Rollback (`HeapSnapshot`):**
   - Because all references are integer indices, `Heap::snapshot()` clones the active vectors (or uses Copy-on-Write pages) in ~1ms, enabling speculative AI-agent execution and instant restoration on failure.

---

## 3. Three-Tier Execution Pipeline

1. **Tier 1 — 32-Bit Register Bytecode VM (`crates/rucl-vm`):**
   - Compiles S-expressions in microseconds to fixed-width 32-bit instructions (`Op: u8`, `A: u8`, `B: u8`, `C: u8` or `Bx: u16`).
   - Fast register window stack (`Vec<Value>`), explicit `UnwindProtect` / `Catch` / `Block` / `Tagbody` frame table, and zero-allocation multiple-values register (`values_buf: SmallVec<[Value; 8]>`).
2. **Tier 2 — Typed SSA IR & Cranelift Native JIT (`crates/rucl-jit`):**
   - Hot functions (or functions compiled via `(compile 'foo)`) lower to `rucl-ir`.
   - `rucl-ir` runs **SBCL-style Interval & Union Type Inference** in parallel across Rust threads (`rayon`), unboxing `Fixnum`, `DoubleFloat`, and specialized arrays (`Simple-Array Double-Float`) into raw hardware registers and SIMD instructions.
3. **Tier 3 — Standalone Native Binaries & C/Fortran Libraries (`rucl build`):**
   - Emits standalone executables or C-ABI shared libraries without bundling an 80 MB core image.
