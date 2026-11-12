//! `rucl-core`: 64-bit Tagged Value representation, Contiguous Vector Arenas,
//! L2-Cache Nursery GC, 1ms World Snapshots, Interned Symbols, and Zero-Copy Typed Arrays.

pub mod arena;
pub mod symbol;
pub mod value;

pub use arena::{Cons, ConsArena, Heap, HeapSnapshot, SpecializedVector};
pub use symbol::{PackageId, SymbolId, SymbolStatus, SymbolTable};
pub use value::{ClassId, ConsId, Tag, Value};
