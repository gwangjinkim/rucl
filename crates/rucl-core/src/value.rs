//! 64-bit Tagged `Value(u64)` layout for RUCL.
//!
//! Layout summary (low 3 or 4 bits):
//! - `0b000` (even 4-bit `0x0` or `0x8`): 61-bit signed `Fixnum` (`val << 3`).
//!   Note: Low 3 bits `000` means `Fixnum + Fixnum` and `Fixnum - Fixnum` work
//!   directly on the raw `u64` word without shifting!
//! - `0x1` (`0b0001`): `Cons` handle: bit 4 = `is_nursery`, bits 32..64 = `u32` arena index.
//! - `0x2` (`0b0010`): `Symbol` handle: bits 32..64 = `SymbolId(u32)`.
//!   - `SymbolId(0)` = `NIL` (which is also the empty list `()` and boolean false).
//!   - `SymbolId(1)` = `T` (canonical boolean true).
//! - `0x3` (`0b0011`): `Immediate` subtags (bits 4..8):
//!   - `0x0`: `Char` (21-bit Unicode scalar in bits 8..29)
//!   - `0x1`: `SingleFloat` (32-bit IEEE-754 `f32` in bits 32..64)
//!   - `0x2`: `ShortStr` (length 0..=6 in bits 8..16, up to 6 UTF-8 bytes in bits 16..64)
//!   - `0xF`: `Unbound` marker (for unbound symbol/slot cells)
//! - `0x4` (`0b0100`): `Vector / String` handle: bits 8..16 = element subtype, bits 32..64 = `u32` index.
//! - `0x5` (`0b0101`): `Function / Closure` handle: bits 8..16 = function kind, bits 32..64 = `u32` index.
//! - `0x6` (`0b0110`): `Instance / Struct` handle: bits 8..32 = 24-bit `ClassId` INLINE, bits 32..64 = `u32` instance index!
//! - `0x7` (`0b0111`): `HeapNumber` (`DoubleFloat`, `Bignum`, `Ratio`, `Complex`): bits 8..16 = kind, bits 32..64 = `u32` index.

use std::fmt;

/// High-level tag category of a 64-bit `Value`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Tag {
    Fixnum,
    Cons,
    Symbol,
    Char,
    SingleFloat,
    ShortStr,
    Unbound,
    Vector,
    Function,
    Instance,
    HeapNumber,
}

/// Identifier of a Cons cell in `ConsArena`.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct ConsId {
    pub index: u32,
    pub is_nursery: bool,
}

/// 24-bit inline class/struct identifier stored directly inside an `Instance` `Value` word!
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct ClassId(pub u32);

/// A 64-bit tagged Common Lisp value.
/// `Copy`, `Eq`, `Hash`, `Send`, `Sync`, and 100% safe Rust.
#[repr(transparent)]
#[derive(Copy, Clone, PartialEq, Eq, Hash)]
pub struct Value(pub u64);

const TAG_MASK_3: u64 = 0b0111;
const TAG_MASK_4: u64 = 0b1111;

const TAG_CONS: u64 = 0b0001;
const TAG_SYMBOL: u64 = 0b0010;
const TAG_IMMEDIATE: u64 = 0b0011;
const TAG_VECTOR: u64 = 0b0100;
const TAG_FUNCTION: u64 = 0b0101;
const TAG_INSTANCE: u64 = 0b0110;
const TAG_HEAP_NUM: u64 = 0b0111;

const IMM_CHAR: u64 = 0x00;
const IMM_SINGLE_FLOAT: u64 = 0x10;
const IMM_SHORT_STR: u64 = 0x20;
const IMM_UNBOUND: u64 = 0xF0;

const NURSERY_BIT: u64 = 1 << 4;

impl Value {
    /// Maximum 61-bit signed fixnum ($2^{60} - 1$).
    pub const MOST_POSITIVE_FIXNUM: i64 = (1_i64 << 60) - 1;
    /// Minimum 61-bit signed fixnum ($-2^{60}$).
    pub const MOST_NEGATIVE_FIXNUM: i64 = -(1_i64 << 60);

    /// Canonical `NIL` (`SymbolId(0)`).
    pub const NIL: Self = Self::from_symbol_raw(0);
    /// Canonical `T` (`SymbolId(1)`).
    pub const T: Self = Self::from_symbol_raw(1);
    /// Canonical `UNBOUND` marker for uninitialized symbol value/function cells or CLOS slots.
    pub const UNBOUND: Self = Self(TAG_IMMEDIATE | IMM_UNBOUND);

    #[inline]
    pub const fn from_symbol_raw(id: u32) -> Self {
        Self(((id as u64) << 32) | TAG_SYMBOL)
    }

    /// Encode a 61-bit signed integer as an immediate `Fixnum`.
    #[inline]
    pub const fn from_fixnum(n: i64) -> Self {
        Self((n << 3) as u64)
    }

    /// Check if this value is an immediate `Fixnum`.
    #[inline]
    pub const fn is_fixnum(self) -> bool {
        (self.0 & TAG_MASK_3) == 0
    }

    /// Extract `Fixnum` as `i64` if this value is a `Fixnum`.
    #[inline]
    pub const fn as_fixnum(self) -> Option<i64> {
        if self.is_fixnum() {
            Some((self.0 as i64) >> 3)
        } else {
            None
        }
    }

    /// Fast checked addition of two `Fixnum` values directly on the tagged representation!
    /// Because low 3 bits are `000`, `(a << 3) + (b << 3) == (a + b) << 3`.
    #[inline]
    pub const fn add_fixnum_fast(self, other: Self) -> Option<Self> {
        if self.is_fixnum() && other.is_fixnum() {
            if let Some(res) = (self.0 as i64).checked_add(other.0 as i64) {
                return Some(Self(res as u64));
            }
        }
        None
    }

    /// Fast checked subtraction of two `Fixnum` values directly on the tagged representation.
    #[inline]
    pub const fn sub_fixnum_fast(self, other: Self) -> Option<Self> {
        if self.is_fixnum() && other.is_fixnum() {
            if let Some(res) = (self.0 as i64).checked_sub(other.0 as i64) {
                return Some(Self(res as u64));
            }
        }
        None
    }

    /// Encode a `ConsId` handle.
    #[inline]
    pub const fn from_cons(id: ConsId) -> Self {
        let nursery_flag = if id.is_nursery { NURSERY_BIT } else { 0 };
        Self(((id.index as u64) << 32) | nursery_flag | TAG_CONS)
    }

    /// True if this value is a `Cons` cell (note: `NIL` is NOT a cons cell in ANSI CL).
    #[inline]
    pub const fn is_cons(self) -> bool {
        (self.0 & TAG_MASK_4) == TAG_CONS
    }

    /// True if this value is a list (`NIL` or `Cons`), matching ANSI `(listp x)`.
    #[inline]
    pub const fn is_list(self) -> bool {
        self.is_nil() || self.is_cons()
    }

    /// True if this value is an atom (`(not (consp x))`), matching ANSI `(atom x)`.
    #[inline]
    pub const fn is_atom(self) -> bool {
        !self.is_cons()
    }

    /// Extract `ConsId` if this value is a `Cons`.
    #[inline]
    pub const fn as_cons(self) -> Option<ConsId> {
        if self.is_cons() {
            Some(ConsId {
                index: (self.0 >> 32) as u32,
                is_nursery: (self.0 & NURSERY_BIT) != 0,
            })
        } else {
            None
        }
    }

    /// True if this value is `NIL`.
    #[inline]
    pub const fn is_nil(self) -> bool {
        self.0 == Self::NIL.0
    }

    /// True if this value is truthy in Common Lisp (anything except `NIL`).
    #[inline]
    pub const fn is_truthy(self) -> bool {
        self.0 != Self::NIL.0
    }

    /// True if this value is a `Symbol` (includes `NIL` and `T`, as required by ANSI CL).
    #[inline]
    pub const fn is_symbol(self) -> bool {
        (self.0 & TAG_MASK_4) == TAG_SYMBOL
    }

    /// Extract raw `u32` symbol index if this value is a `Symbol`.
    #[inline]
    pub const fn as_symbol_raw(self) -> Option<u32> {
        if self.is_symbol() {
            Some((self.0 >> 32) as u32)
        } else {
            None
        }
    }

    /// Encode a Unicode `char` as an immediate value.
    #[inline]
    pub const fn from_char(c: char) -> Self {
        Self(((c as u64) << 8) | IMM_CHAR | TAG_IMMEDIATE)
    }

    /// Extract `char` if this value is a `Char`.
    #[inline]
    pub const fn as_char(self) -> Option<char> {
        if (self.0 & 0xFF) == (IMM_CHAR | TAG_IMMEDIATE) {
            char::from_u32(((self.0 >> 8) & 0x1F_FFFF) as u32)
        } else {
            None
        }
    }

    /// Encode an `f32` (`single-float`) as an immediate value (0 heap allocation).
    #[inline]
    pub const fn from_f32(f: f32) -> Self {
        let bits = f.to_bits() as u64;
        Self((bits << 32) | IMM_SINGLE_FLOAT | TAG_IMMEDIATE)
    }

    /// Extract `f32` if this value is a `SingleFloat`.
    #[inline]
    pub const fn as_f32(self) -> Option<f32> {
        if (self.0 & 0xFF) == (IMM_SINGLE_FLOAT | TAG_IMMEDIATE) {
            Some(f32::from_bits((self.0 >> 32) as u32))
        } else {
            None
        }
    }

    /// Encode a short UTF-8 string (0..=6 bytes) directly inside the 64-bit `Value`!
    /// Encode up to 6 raw bytes as an inline `ShortStr`.
    #[inline]
    pub fn from_short_str_bytes(bytes: &[u8]) -> Option<Self> {
        if bytes.len() > 6 {
            return None;
        }
        let mut word: u64 = ((bytes.len() as u64) << 8) | IMM_SHORT_STR | TAG_IMMEDIATE;
        for (i, &b) in bytes.iter().enumerate() {
            word |= (b as u64) << (16 + i * 8);
        }
        Some(Self(word))
    }

    pub fn from_short_str(s: &str) -> Option<Self> {
        Self::from_short_str_bytes(s.as_bytes())
    }

    /// Decode an inline short string into a stack buffer `[u8; 6]` and length.
    #[inline]
    pub fn as_short_str_bytes(self) -> Option<([u8; 6], usize)> {
        if (self.0 & 0xFF) != (IMM_SHORT_STR | TAG_IMMEDIATE) {
            return None;
        }
        let len = ((self.0 >> 8) & 0xFF) as usize;
        if len > 6 {
            return None;
        }
        let mut buf = [0u8; 6];
        for (i, slot) in buf.iter_mut().enumerate().take(len) {
            *slot = ((self.0 >> (16 + i * 8)) & 0xFF) as u8;
        }
        Some((buf, len))
    }

    /// Encode a CLOS/Struct instance with an INLINE 24-bit `ClassId` and 32-bit instance index!
    #[inline]
    pub const fn from_instance(class_id: ClassId, instance_idx: u32) -> Self {
        let cid = (class_id.0 & 0x00FF_FFFF) as u64;
        Self(((instance_idx as u64) << 32) | (cid << 8) | TAG_INSTANCE)
    }

    /// Extract `(ClassId, instance_idx)` in 1 CPU cycle without dereferencing memory!
    #[inline]
    pub const fn as_instance(self) -> Option<(ClassId, u32)> {
        if (self.0 & TAG_MASK_4) == TAG_INSTANCE {
            let class_id = ClassId(((self.0 >> 8) & 0x00FF_FFFF) as u32);
            let idx = (self.0 >> 32) as u32;
            Some((class_id, idx))
        } else {
            None
        }
    }

    /// Encode a Vector / String arena handle (`subtype`: 0 = general ` #( ) `, 1 = `String`, 2 = `f64`, 3 = `i32`, 4 = `u8`).
    #[inline]
    pub const fn from_vector(subtype: u8, index: u32) -> Self {
        Self(((index as u64) << 32) | ((subtype as u64) << 8) | TAG_VECTOR)
    }

    #[inline]
    pub const fn as_vector(self) -> Option<(u8, u32)> {
        if (self.0 & TAG_MASK_4) == TAG_VECTOR {
            Some((((self.0 >> 8) & 0xFF) as u8, (self.0 >> 32) as u32))
        } else {
            None
        }
    }

    /// Encode a Function / Closure handle (`kind`: 0 = BytecodeClosure, 1 = Builtin, 2 = NativeJit, 3 = GenericFunction).
    #[inline]
    pub const fn from_function(kind: u8, index: u32) -> Self {
        Self(((index as u64) << 32) | ((kind as u64) << 8) | TAG_FUNCTION)
    }

    #[inline]
    pub const fn as_function(self) -> Option<(u8, u32)> {
        if (self.0 & TAG_MASK_4) == TAG_FUNCTION {
            Some((((self.0 >> 8) & 0xFF) as u8, (self.0 >> 32) as u32))
        } else {
            None
        }
    }

    /// Encode a HeapNumber (`kind`: 0 = `DoubleFloat`, 1 = `Bignum`, 2 = `Ratio`, 3 = `Complex`).
    #[inline]
    pub const fn from_heap_number(kind: u8, index: u32) -> Self {
        Self(((index as u64) << 32) | ((kind as u64) << 8) | TAG_HEAP_NUM)
    }

    #[inline]
    pub const fn as_heap_number(self) -> Option<(u8, u32)> {
        if (self.0 & TAG_MASK_4) == TAG_HEAP_NUM {
            Some((((self.0 >> 8) & 0xFF) as u8, (self.0 >> 32) as u32))
        } else {
            None
        }
    }

    /// Return the high-level `Tag` of this value.
    #[inline]
    pub const fn tag(self) -> Tag {
        if self.is_fixnum() {
            return Tag::Fixnum;
        }
        match self.0 & TAG_MASK_4 {
            TAG_CONS => Tag::Cons,
            TAG_SYMBOL => Tag::Symbol,
            TAG_IMMEDIATE => match self.0 & 0xF0 {
                IMM_CHAR => Tag::Char,
                IMM_SINGLE_FLOAT => Tag::SingleFloat,
                IMM_SHORT_STR => Tag::ShortStr,
                _ => Tag::Unbound,
            },
            TAG_VECTOR => Tag::Vector,
            TAG_FUNCTION => Tag::Function,
            TAG_INSTANCE => Tag::Instance,
            TAG_HEAP_NUM => Tag::HeapNumber,
            _ => unreachable!(),
        }
    }
}

impl fmt::Debug for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.tag() {
            Tag::Fixnum => write!(f, "Fixnum({})", self.as_fixnum().unwrap_or(0)),
            Tag::Cons => {
                let id = self.as_cons().unwrap();
                write!(f, "Cons(idx={}, nursery={})", id.index, id.is_nursery)
            }
            Tag::Symbol => match self.as_symbol_raw().unwrap() {
                0 => write!(f, "NIL"),
                1 => write!(f, "T"),
                id => write!(f, "Symbol({id})"),
            },
            Tag::Char => write!(f, "Char({:?})", self.as_char().unwrap_or('\0')),
            Tag::SingleFloat => write!(f, "SingleFloat({})", self.as_f32().unwrap_or(0.0)),
            Tag::ShortStr => {
                let (buf, len) = self.as_short_str_bytes().unwrap();
                let s = std::str::from_utf8(&buf[..len]).unwrap_or("<invalid>");
                write!(f, "ShortStr({s:?})")
            }
            Tag::Unbound => write!(f, "#<UNBOUND>"),
            Tag::Vector => {
                let (sub, idx) = self.as_vector().unwrap();
                write!(f, "Vector(sub={sub}, idx={idx})")
            }
            Tag::Function => {
                let (kind, idx) = self.as_function().unwrap();
                write!(f, "Function(kind={kind}, idx={idx})")
            }
            Tag::Instance => {
                let (cid, idx) = self.as_instance().unwrap();
                write!(f, "Instance(class={}, idx={idx})", cid.0)
            }
            Tag::HeapNumber => {
                let (kind, idx) = self.as_heap_number().unwrap();
                write!(f, "HeapNumber(kind={kind}, idx={idx})")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_fixnum_encoding_and_fast_arithmetic() {
        for &n in &[
            0_i64,
            1,
            -1,
            42,
            -42,
            i32::MAX as i64,
            i32::MIN as i64,
            Value::MOST_POSITIVE_FIXNUM,
            Value::MOST_NEGATIVE_FIXNUM,
        ] {
            let v = Value::from_fixnum(n);
            assert!(v.is_fixnum(), "Expected fixnum for {n}");
            assert_eq!(v.tag(), Tag::Fixnum);
            assert_eq!(v.as_fixnum(), Some(n));
            assert!(v.is_atom());
            assert!(!v.is_cons());
            assert!(v.is_truthy());
        }

        // Fast unshifted addition & subtraction
        let a = Value::from_fixnum(123_456);
        let b = Value::from_fixnum(-23_456);
        assert_eq!(a.add_fixnum_fast(b), Some(Value::from_fixnum(100_000)));
        assert_eq!(a.sub_fixnum_fast(b), Some(Value::from_fixnum(146_912)));
    }

    #[test]
    fn test_nil_t_and_symbols() {
        assert!(Value::NIL.is_nil());
        assert!(!Value::NIL.is_truthy());
        assert!(Value::NIL.is_symbol());
        assert!(Value::NIL.is_list());
        assert!(Value::NIL.is_atom());
        assert!(!Value::NIL.is_cons());

        assert!(!Value::T.is_nil());
        assert!(Value::T.is_truthy());
        assert!(Value::T.is_symbol());
        assert!(!Value::T.is_list());
        assert!(Value::T.is_atom());

        let sym = Value::from_symbol_raw(999);
        assert_eq!(sym.tag(), Tag::Symbol);
        assert_eq!(sym.as_symbol_raw(), Some(999));
    }

    #[test]
    fn test_cons_nursery_and_old_tags() {
        let n_cons = Value::from_cons(ConsId {
            index: 42,
            is_nursery: true,
        });
        assert!(n_cons.is_cons());
        assert!(n_cons.is_list());
        assert!(!n_cons.is_atom());
        assert_eq!(
            n_cons.as_cons(),
            Some(ConsId {
                index: 42,
                is_nursery: true
            })
        );

        let old_cons = Value::from_cons(ConsId {
            index: 1_000_000,
            is_nursery: false,
        });
        assert_eq!(
            old_cons.as_cons(),
            Some(ConsId {
                index: 1_000_000,
                is_nursery: false
            })
        );
    }

    #[test]
    fn test_immediates_char_float_short_str() {
        for c in ['a', 'Z', '0', 'λ', '🦀'] {
            let v = Value::from_char(c);
            assert_eq!(v.tag(), Tag::Char);
            assert_eq!(v.as_char(), Some(c));
        }

        let f = Value::from_f32(std::f32::consts::PI);
        assert_eq!(f.tag(), Tag::SingleFloat);
        assert_eq!(f.as_f32(), Some(std::f32::consts::PI));

        // Up to 6-byte strings are stored inline with ZERO heap allocation!
        let s = Value::from_short_str("DEFUN").expect("5 bytes fits inline");
        assert_eq!(s.tag(), Tag::ShortStr);
        let (buf, len) = s.as_short_str_bytes().unwrap();
        assert_eq!(&buf[..len], b"DEFUN");

        assert!(Value::from_short_str("7-BYTES").is_none());
    }

    #[test]
    fn test_inline_class_id_for_1_cycle_clos_dispatch() {
        let inst = Value::from_instance(ClassId(0x00AB_CDEF), 77_777);
        assert_eq!(inst.tag(), Tag::Instance);
        assert_eq!(inst.as_instance(), Some((ClassId(0x00AB_CDEF), 77_777)));
    }
}
