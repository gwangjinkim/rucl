//! Exact 4-domain ANSI `REAL` type-interval algebra (`INTEGER`, `RATIO`, `SINGLE-FLOAT`, `DOUBLE-FLOAT`).
//!
//! In ANSI Common Lisp, `REAL` is the exact disjoint union of `INTEGER`, `RATIO`,
//! `SINGLE-FLOAT` (== `SHORT-FLOAT` in RUCL), and `DOUBLE-FLOAT` (== `LONG-FLOAT` in RUCL).
//! Decomposing numeric type specifiers (`REAL`, `RATIONAL`, `INTEGER`, `RATIO`, `FLOAT`,
//! `SINGLE-FLOAT`, `DOUBLE-FLOAT`, `FIXNUM`, `BIGNUM`, `BIT`, `SIGNED-BYTE`, `UNSIGNED-BYTE`,
//! `MOD`, `EQL`, `MEMBER`, `OR`, `AND`, `NOT`) into this 4-component partition allows
//! `SUBTYPEP` to decide arbitrary boolean combinations of numeric intervals with `(ok, T)`.

use std::cmp::Ordering;

use rucl_core::{BigInt, SymbolId, Value, ratio_to_f64};

use crate::{ControlSignal, IntSet, Vm};

/// Reduced exact rational (`den > 0`, `gcd(|num|, den) == 1`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BigRat {
    pub num: BigInt,
    pub den: BigInt,
}

impl BigRat {
    pub fn new(mut num: BigInt, mut den: BigInt) -> Self {
        debug_assert!(!den.is_zero());
        if den.is_negative() {
            num = num.neg();
            den = den.neg();
        }
        if num.is_zero() {
            return Self {
                num: BigInt::zero(),
                den: BigInt::one(),
            };
        }
        let g = num.abs().gcd(&den);
        if !g.is_one() {
            num = num.div_rem(&g).unwrap().0;
            den = den.div_rem(&g).unwrap().0;
        }
        Self { num, den }
    }

    pub fn from_int(n: BigInt) -> Self {
        Self {
            num: n,
            den: BigInt::one(),
        }
    }

    pub fn is_integer(&self) -> bool {
        self.den.is_one()
    }

    pub fn floor(&self) -> BigInt {
        let (q, r) = self.num.div_rem(&self.den).unwrap();
        if r.is_negative() {
            q.sub(&BigInt::one())
        } else {
            q
        }
    }

    pub fn ceil(&self) -> BigInt {
        let (q, r) = self.num.div_rem(&self.den).unwrap();
        if r.is_positive() {
            q.add(&BigInt::one())
        } else {
            q
        }
    }

    /// Smallest finite `f32` that is `>= self` (if `inc`) or `> self` (if `!inc`).
    pub fn ceil_f32(&self, inc: bool) -> Option<f32> {
        let approx = ratio_to_f64(&self.num, &self.den);
        if approx > f64::from(f32::MAX) {
            return None;
        }
        if approx < f64::from(-f32::MAX) {
            return Some(-f32::MAX);
        }
        let mut x = norm_f32(approx as f32);
        // Step down if we overshot, then step up until satisfied.
        while x.is_finite() {
            let xr = f64_to_bigrat(f64::from(x))?;
            let ok = if inc { xr >= *self } else { xr > *self };
            if !ok {
                break;
            }
            let prev = norm_f32(x.next_down());
            if !prev.is_finite() {
                return Some(x);
            }
            let pr = f64_to_bigrat(f64::from(prev))?;
            if (inc && pr >= *self) || (!inc && pr > *self) {
                x = prev;
            } else {
                return Some(x);
            }
        }
        while x.is_finite() {
            let xr = f64_to_bigrat(f64::from(x))?;
            if (inc && xr >= *self) || (!inc && xr > *self) {
                return Some(x);
            }
            x = norm_f32(x.next_up());
        }
        None
    }

    /// Largest finite `f32` that is `<= self` (if `inc`) or `< self` (if `!inc`).
    pub fn floor_f32(&self, inc: bool) -> Option<f32> {
        let approx = ratio_to_f64(&self.num, &self.den);
        if approx < f64::from(-f32::MAX) {
            return None;
        }
        if approx > f64::from(f32::MAX) {
            return Some(f32::MAX);
        }
        let mut x = norm_f32(approx as f32);
        while x.is_finite() {
            let xr = f64_to_bigrat(f64::from(x))?;
            let ok = if inc { xr <= *self } else { xr < *self };
            if !ok {
                break;
            }
            let next = norm_f32(x.next_up());
            if !next.is_finite() {
                return Some(x);
            }
            let nr = f64_to_bigrat(f64::from(next))?;
            if (inc && nr <= *self) || (!inc && nr < *self) {
                x = next;
            } else {
                return Some(x);
            }
        }
        while x.is_finite() {
            let xr = f64_to_bigrat(f64::from(x))?;
            if (inc && xr <= *self) || (!inc && xr < *self) {
                return Some(x);
            }
            x = norm_f32(x.next_down());
        }
        None
    }

    /// Smallest finite `f64` that is `>= self` (if `inc`) or `> self` (if `!inc`).
    pub fn ceil_f64(&self, inc: bool) -> Option<f64> {
        let approx = ratio_to_f64(&self.num, &self.den);
        if approx.is_infinite() {
            return if approx.is_sign_positive() {
                None
            } else {
                Some(-f64::MAX)
            };
        }
        let mut x = norm_f64(approx);
        while x.is_finite() {
            let xr = f64_to_bigrat(x)?;
            let ok = if inc { xr >= *self } else { xr > *self };
            if !ok {
                break;
            }
            let prev = norm_f64(x.next_down());
            if !prev.is_finite() {
                return Some(x);
            }
            let pr = f64_to_bigrat(prev)?;
            if (inc && pr >= *self) || (!inc && pr > *self) {
                x = prev;
            } else {
                return Some(x);
            }
        }
        while x.is_finite() {
            let xr = f64_to_bigrat(x)?;
            if (inc && xr >= *self) || (!inc && xr > *self) {
                return Some(x);
            }
            x = norm_f64(x.next_up());
        }
        None
    }

    /// Largest finite `f64` that is `<= self` (if `inc`) or `< self` (if `!inc`).
    pub fn floor_f64(&self, inc: bool) -> Option<f64> {
        let approx = ratio_to_f64(&self.num, &self.den);
        if approx.is_infinite() {
            return if approx.is_sign_negative() {
                None
            } else {
                Some(f64::MAX)
            };
        }
        let mut x = norm_f64(approx);
        while x.is_finite() {
            let xr = f64_to_bigrat(x)?;
            let ok = if inc { xr <= *self } else { xr < *self };
            if !ok {
                break;
            }
            let next = norm_f64(x.next_up());
            if !next.is_finite() {
                return Some(x);
            }
            let nr = f64_to_bigrat(next)?;
            if (inc && nr <= *self) || (!inc && nr < *self) {
                x = next;
            } else {
                return Some(x);
            }
        }
        while x.is_finite() {
            let xr = f64_to_bigrat(x)?;
            if (inc && xr <= *self) || (!inc && xr < *self) {
                return Some(x);
            }
            x = norm_f64(x.next_down());
        }
        None
    }
}

impl Ord for BigRat {
    fn cmp(&self, other: &Self) -> Ordering {
        self.num.mul(&other.den).cmp(&other.num.mul(&self.den))
    }
}

impl PartialOrd for BigRat {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[inline]
fn norm_f32(x: f32) -> f32 {
    if x == 0.0 { 0.0 } else { x }
}

#[inline]
fn norm_f64(x: f64) -> f64 {
    if x == 0.0 { 0.0 } else { x }
}

pub(crate) fn f64_to_bigrat(f: f64) -> Option<BigRat> {
    if !f.is_finite() {
        return None;
    }
    if f == 0.0 {
        return Some(BigRat::from_int(BigInt::zero()));
    }
    let bits = f.to_bits();
    let neg = (bits >> 63) != 0;
    let raw_exp = ((bits >> 52) & 0x7FF) as i32;
    let frac = bits & ((1u64 << 52) - 1);
    let (mant, exp) = if raw_exp == 0 {
        (frac, -1074)
    } else {
        (frac | (1u64 << 52), raw_exp - 1075)
    };
    let tz = mant.trailing_zeros();
    let m = mant >> tz;
    let e = exp + tz as i32;
    let mut num = BigInt::from_u64(m);
    if neg {
        num = num.neg();
    }
    if e >= 0 {
        Some(BigRat::from_int(num.shl_bits(e as u32)))
    } else {
        Some(BigRat {
            num,
            den: BigInt::one().shl_bits((-e) as u32),
        })
    }
}

/// An interval over non-integer `RATIO` values.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RatioIv {
    /// `None` = `-∞`, `Some((v, inclusive))`
    pub lo: Option<(BigRat, bool)>,
    /// `None` = `+∞`, `Some((v, inclusive))`
    pub hi: Option<(BigRat, bool)>,
}

impl RatioIv {
    /// Canonicalize endpoints (integers are never in `RATIO`, so `[k, ...` == `(k, ...`) and check non-empty.
    fn canonical(mut self) -> Option<Self> {
        if let Some((ref r, ref mut inc)) = self.lo
            && *inc
            && r.is_integer()
        {
            *inc = false;
        }
        if let Some((ref r, ref mut inc)) = self.hi
            && *inc
            && r.is_integer()
        {
            *inc = false;
        }
        if let (Some((a, la)), Some((b, hb))) = (&self.lo, &self.hi) {
            match a.cmp(b) {
                Ordering::Greater => return None,
                Ordering::Equal if !(*la && *hb) => return None,
                _ => {}
            }
        }
        Some(self)
    }
}

fn cmp_ratio_lo(a: Option<&(BigRat, bool)>, b: Option<&(BigRat, bool)>) -> Ordering {
    match (a, b) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Less,
        (Some(_), None) => Ordering::Greater,
        (Some((av, ai)), Some((bv, bi))) => match av.cmp(bv) {
            Ordering::Equal => bi.cmp(ai), // inclusive comes BEFORE exclusive at same point
            o => o,
        },
    }
}

fn cmp_ratio_hi(a: Option<&(BigRat, bool)>, b: Option<&(BigRat, bool)>) -> Ordering {
    match (a, b) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some((av, ai)), Some((bv, bi))) => match av.cmp(bv) {
            Ordering::Equal => ai.cmp(bi), // exclusive comes BEFORE inclusive at same point
            o => o,
        },
    }
}

fn ratio_normalize(raw: Vec<RatioIv>) -> Vec<RatioIv> {
    let mut ivs: Vec<RatioIv> = raw.into_iter().filter_map(RatioIv::canonical).collect();
    ivs.sort_by(|a, b| cmp_ratio_lo(a.lo.as_ref(), b.lo.as_ref()));
    let mut out: Vec<RatioIv> = Vec::new();
    for iv in ivs {
        if let Some(last) = out.last_mut() {
            let can_merge = match (&last.hi, &iv.lo) {
                (None, _) | (_, None) => true,
                (Some((ah, ahi)), Some((bl, bli))) => match ah.cmp(bl) {
                    Ordering::Greater => true,
                    Ordering::Equal => *ahi || *bli || ah.is_integer(),
                    Ordering::Less => false,
                },
            };
            if can_merge {
                if cmp_ratio_hi(iv.hi.as_ref(), last.hi.as_ref()) == Ordering::Greater {
                    last.hi = iv.hi;
                }
                continue;
            }
        }
        out.push(iv);
    }
    out
}

fn ratio_union(a: &[RatioIv], b: &[RatioIv]) -> Vec<RatioIv> {
    let mut v = Vec::with_capacity(a.len() + b.len());
    v.extend_from_slice(a);
    v.extend_from_slice(b);
    ratio_normalize(v)
}

fn ratio_intersect(a: &[RatioIv], b: &[RatioIv]) -> Vec<RatioIv> {
    let mut out = Vec::new();
    for x in a {
        for y in b {
            let lo = if cmp_ratio_lo(x.lo.as_ref(), y.lo.as_ref()) == Ordering::Greater {
                x.lo.clone()
            } else {
                y.lo.clone()
            };
            let hi = if cmp_ratio_hi(x.hi.as_ref(), y.hi.as_ref()) == Ordering::Less {
                x.hi.clone()
            } else {
                y.hi.clone()
            };
            if let Some(iv) = (RatioIv { lo, hi }).canonical() {
                out.push(iv);
            }
        }
    }
    ratio_normalize(out)
}

fn ratio_complement(a: &[RatioIv]) -> Vec<RatioIv> {
    let mut out = Vec::new();
    let mut cur_lo: Option<(BigRat, bool)> = None;
    for iv in a {
        if let Some((ref lo_v, lo_inc)) = iv.lo {
            if let Some(piece) = (RatioIv {
                lo: cur_lo.clone(),
                hi: Some((lo_v.clone(), !lo_inc)),
            })
            .canonical()
            {
                out.push(piece);
            }
        }
        match iv.hi {
            None => return ratio_normalize(out),
            Some((ref hi_v, hi_inc)) => {
                cur_lo = Some((hi_v.clone(), !hi_inc));
            }
        }
    }
    if let Some(piece) = (RatioIv {
        lo: cur_lo,
        hi: None,
    })
    .canonical()
    {
        out.push(piece);
    }
    ratio_normalize(out)
}

fn ratio_is_subset(a: &[RatioIv], b: &[RatioIv]) -> bool {
    a.iter().all(|x| {
        b.iter().any(|y| {
            cmp_ratio_lo(y.lo.as_ref(), x.lo.as_ref()) != Ordering::Greater
                && cmp_ratio_hi(y.hi.as_ref(), x.hi.as_ref()) != Ordering::Less
        })
    })
}

/// Sorted, disjoint, merged closed `[lo, hi]` intervals over finite `f32` (`-0.0` normalized to `0.0`).
type F32Set = Vec<(f32, f32)>;
/// Sorted, disjoint, merged closed `[lo, hi]` intervals over finite `f64` (`-0.0` normalized to `0.0`).
type F64Set = Vec<(f64, f64)>;

fn f32_normalize(raw: F32Set) -> F32Set {
    let mut ivs: F32Set = raw
        .into_iter()
        .map(|(a, b)| (norm_f32(a), norm_f32(b)))
        .filter(|(a, b)| a.is_finite() && b.is_finite() && a <= b)
        .collect();
    ivs.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut out: F32Set = Vec::new();
    for (lo, hi) in ivs {
        if let Some(last) = out.last_mut() {
            let next_after = norm_f32(last.1.next_up());
            if !next_after.is_finite() || next_after >= lo {
                if hi > last.1 {
                    last.1 = hi;
                }
                continue;
            }
        }
        out.push((lo, hi));
    }
    out
}

fn f32_union(a: &[(f32, f32)], b: &[(f32, f32)]) -> F32Set {
    let mut v = Vec::with_capacity(a.len() + b.len());
    v.extend_from_slice(a);
    v.extend_from_slice(b);
    f32_normalize(v)
}

fn f32_intersect(a: &[(f32, f32)], b: &[(f32, f32)]) -> F32Set {
    let mut out = Vec::new();
    for &(x0, x1) in a {
        for &(y0, y1) in b {
            let lo = x0.max(y0);
            let hi = x1.min(y1);
            if lo <= hi {
                out.push((lo, hi));
            }
        }
    }
    f32_normalize(out)
}

fn f32_complement(a: &[(f32, f32)]) -> F32Set {
    let mut out = Vec::new();
    let mut cur = -f32::MAX;
    for &(lo, hi) in a {
        if lo > cur {
            let prev = norm_f32(lo.next_down());
            if prev.is_finite() && prev >= cur {
                out.push((cur, prev));
            }
        }
        let next = norm_f32(hi.next_up());
        if !next.is_finite() {
            return f32_normalize(out);
        }
        cur = next;
    }
    if cur <= f32::MAX {
        out.push((cur, f32::MAX));
    }
    f32_normalize(out)
}

fn f32_is_subset(a: &[(f32, f32)], b: &[(f32, f32)]) -> bool {
    a.iter()
        .all(|&(x0, x1)| b.iter().any(|&(y0, y1)| y0 <= x0 && x1 <= y1))
}

fn f64_normalize(raw: F64Set) -> F64Set {
    let mut ivs: F64Set = raw
        .into_iter()
        .map(|(a, b)| (norm_f64(a), norm_f64(b)))
        .filter(|(a, b)| a.is_finite() && b.is_finite() && a <= b)
        .collect();
    ivs.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut out: F64Set = Vec::new();
    for (lo, hi) in ivs {
        if let Some(last) = out.last_mut() {
            let next_after = norm_f64(last.1.next_up());
            if !next_after.is_finite() || next_after >= lo {
                if hi > last.1 {
                    last.1 = hi;
                }
                continue;
            }
        }
        out.push((lo, hi));
    }
    out
}

fn f64_union(a: &[(f64, f64)], b: &[(f64, f64)]) -> F64Set {
    let mut v = Vec::with_capacity(a.len() + b.len());
    v.extend_from_slice(a);
    v.extend_from_slice(b);
    f64_normalize(v)
}

fn f64_intersect(a: &[(f64, f64)], b: &[(f64, f64)]) -> F64Set {
    let mut out = Vec::new();
    for &(x0, x1) in a {
        for &(y0, y1) in b {
            let lo = x0.max(y0);
            let hi = x1.min(y1);
            if lo <= hi {
                out.push((lo, hi));
            }
        }
    }
    f64_normalize(out)
}

fn f64_complement(a: &[(f64, f64)]) -> F64Set {
    let mut out = Vec::new();
    let mut cur = -f64::MAX;
    for &(lo, hi) in a {
        if lo > cur {
            let prev = norm_f64(lo.next_down());
            if prev.is_finite() && prev >= cur {
                out.push((cur, prev));
            }
        }
        let next = norm_f64(hi.next_up());
        if !next.is_finite() {
            return f64_normalize(out);
        }
        cur = next;
    }
    if cur <= f64::MAX {
        out.push((cur, f64::MAX));
    }
    f64_normalize(out)
}

fn f64_is_subset(a: &[(f64, f64)], b: &[(f64, f64)]) -> bool {
    a.iter()
        .all(|&(x0, x1)| b.iter().any(|&(y0, y1)| y0 <= x0 && x1 <= y1))
}

/// Exact 4-domain partition of any subtype of `REAL`.
#[derive(Clone, Debug)]
pub(crate) struct RealSet {
    pub ints: IntSet,
    pub ratios: Vec<RatioIv>,
    pub f32s: F32Set,
    pub f64s: F64Set,
}

impl RealSet {
    pub fn empty() -> Self {
        Self {
            ints: Vec::new(),
            ratios: Vec::new(),
            f32s: Vec::new(),
            f64s: Vec::new(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.ints.is_empty()
            && self.ratios.is_empty()
            && self.f32s.is_empty()
            && self.f64s.is_empty()
    }

    pub fn union(&self, other: &Self) -> Self {
        Self {
            ints: Vm::intset_union(&self.ints, &other.ints),
            ratios: ratio_union(&self.ratios, &other.ratios),
            f32s: f32_union(&self.f32s, &other.f32s),
            f64s: f64_union(&self.f64s, &other.f64s),
        }
    }

    pub fn intersect(&self, other: &Self) -> Self {
        Self {
            ints: Vm::intset_intersect(&self.ints, &other.ints),
            ratios: ratio_intersect(&self.ratios, &other.ratios),
            f32s: f32_intersect(&self.f32s, &other.f32s),
            f64s: f64_intersect(&self.f64s, &other.f64s),
        }
    }

    pub fn subtract(&self, other: &Self) -> Self {
        Self {
            ints: Vm::intset_diff(&self.ints, &other.ints),
            ratios: ratio_intersect(&self.ratios, &ratio_complement(&other.ratios)),
            f32s: f32_intersect(&self.f32s, &f32_complement(&other.f32s)),
            f64s: f64_intersect(&self.f64s, &f64_complement(&other.f64s)),
        }
    }

    pub fn is_subset(&self, other: &Self) -> bool {
        Vm::intset_is_subset(&self.ints, &other.ints)
            && ratio_is_subset(&self.ratios, &other.ratios)
            && f32_is_subset(&self.f32s, &other.f32s)
            && f64_is_subset(&self.f64s, &other.f64s)
    }
}

enum ParsedBound {
    Wildcard,
    Limit(BigRat, bool),
}

const DOM_INT: u8 = 1;
const DOM_RATIO: u8 = 2;
const DOM_F32: u8 = 4;
const DOM_F64: u8 = 8;

impl Vm {
    fn value_to_bigrat(&self, v: Value) -> Option<BigRat> {
        if let Some((n, d)) = self.heap.get_rational_big(v) {
            return Some(BigRat::new(n, d));
        }
        if let Some(f) = v.as_f32() {
            return f64_to_bigrat(f64::from(f));
        }
        if let Some(f) = self.heap.get_double_f64(v) {
            return f64_to_bigrat(f);
        }
        None
    }

    fn parse_real_bound(&self, bound: Value) -> Option<ParsedBound> {
        if let Some(sr) = bound.as_symbol_raw()
            && self.heap.symbols.name(SymbolId(sr)) == "*"
        {
            return Some(ParsedBound::Wildcard);
        }
        if let Some(cid) = bound.as_cons() {
            let car = self.heap.conses.car(cid);
            let cdr = self.heap.conses.cdr(cid);
            if !cdr.is_nil() {
                return None;
            }
            return self
                .value_to_bigrat(car)
                .map(|r| ParsedBound::Limit(r, false));
        }
        self.value_to_bigrat(bound)
            .map(|r| ParsedBound::Limit(r, true))
    }

    fn real_interval_to_set(
        domains: u8,
        lo: Option<&(BigRat, bool)>,
        hi: Option<&(BigRat, bool)>,
    ) -> RealSet {
        let ints = if domains & DOM_INT != 0 {
            let ilo = lo.map(|(r, inc)| {
                if *inc {
                    r.ceil()
                } else {
                    r.floor().add(&BigInt::one())
                }
            });
            let ihi = hi.map(|(r, inc)| {
                if *inc {
                    r.floor()
                } else {
                    r.ceil().sub(&BigInt::one())
                }
            });
            Self::intset_normalize(vec![(ilo, ihi)])
        } else {
            Vec::new()
        };
        let ratios = if domains & DOM_RATIO != 0 {
            ratio_normalize(vec![RatioIv {
                lo: lo.cloned(),
                hi: hi.cloned(),
            }])
        } else {
            Vec::new()
        };
        let f32s = if domains & DOM_F32 != 0 {
            let flo = match lo {
                None => Some(-f32::MAX),
                Some((r, inc)) => r.ceil_f32(*inc),
            };
            let fhi = match hi {
                None => Some(f32::MAX),
                Some((r, inc)) => r.floor_f32(*inc),
            };
            match (flo, fhi) {
                (Some(a), Some(b)) if a <= b => f32_normalize(vec![(a, b)]),
                _ => Vec::new(),
            }
        } else {
            Vec::new()
        };
        let f64s = if domains & DOM_F64 != 0 {
            let flo = match lo {
                None => Some(-f64::MAX),
                Some((r, inc)) => r.ceil_f64(*inc),
            };
            let fhi = match hi {
                None => Some(f64::MAX),
                Some((r, inc)) => r.floor_f64(*inc),
            };
            match (flo, fhi) {
                (Some(a), Some(b)) if a <= b => f64_normalize(vec![(a, b)]),
                _ => Vec::new(),
            }
        } else {
            Vec::new()
        };
        RealSet {
            ints,
            ratios,
            f32s,
            f64s,
        }
    }

    /// Convert any ANSI type specifier that denotes a subset of `REAL` into its exact 4-domain `RealSet`.
    /// Returns `Ok(None)` if the type specifier may contain non-`REAL` values or is not purely numeric.
    pub(crate) fn type_spec_to_realset(
        &mut self,
        raw: Value,
        depth: usize,
    ) -> Result<Option<RealSet>, ControlSignal> {
        if depth > 16 {
            return Ok(None);
        }
        let spec = self.expand_type_spec(raw)?;
        if spec.is_nil() {
            return Ok(Some(RealSet::empty()));
        }
        if let Some(ints) = self.type_spec_to_intset(spec, depth)? {
            return Ok(Some(RealSet {
                ints,
                ratios: Vec::new(),
                f32s: Vec::new(),
                f64s: Vec::new(),
            }));
        }
        if let Some(s) = spec.as_symbol_raw() {
            let name = self.heap.symbols.name(SymbolId(s));
            return Ok(match name {
                "REAL" => Some(Self::real_interval_to_set(
                    DOM_INT | DOM_RATIO | DOM_F32 | DOM_F64,
                    None,
                    None,
                )),
                "RATIONAL" => Some(Self::real_interval_to_set(
                    DOM_INT | DOM_RATIO,
                    None,
                    None,
                )),
                "RATIO" => Some(Self::real_interval_to_set(DOM_RATIO, None, None)),
                "FLOAT" => Some(Self::real_interval_to_set(DOM_F32 | DOM_F64, None, None)),
                "SINGLE-FLOAT" | "SHORT-FLOAT" => {
                    Some(Self::real_interval_to_set(DOM_F32, None, None))
                }
                "DOUBLE-FLOAT" | "LONG-FLOAT" => {
                    Some(Self::real_interval_to_set(DOM_F64, None, None))
                }
                _ => None,
            });
        }
        let Ok(parts) = self.heap.list_to_vec(spec) else {
            return Ok(None);
        };
        let Some(h) = parts.first().and_then(|v| v.as_symbol_raw()) else {
            return Ok(None);
        };
        let head = self.heap.symbols.name(SymbolId(h)).to_string();
        match head.as_str() {
            "REAL" | "RATIONAL" | "FLOAT" | "SINGLE-FLOAT" | "SHORT-FLOAT" | "DOUBLE-FLOAT"
            | "LONG-FLOAT" => {
                if parts.len() > 3 {
                    return Ok(None);
                }
                let lo = if parts.len() >= 2 {
                    let Some(b) = self.parse_real_bound(parts[1]) else {
                        return Ok(None);
                    };
                    match b {
                        ParsedBound::Wildcard => None,
                        ParsedBound::Limit(r, inc) => Some((r, inc)),
                    }
                } else {
                    None
                };
                let hi = if parts.len() >= 3 {
                    let Some(b) = self.parse_real_bound(parts[2]) else {
                        return Ok(None);
                    };
                    match b {
                        ParsedBound::Wildcard => None,
                        ParsedBound::Limit(r, inc) => Some((r, inc)),
                    }
                } else {
                    None
                };
                let domains = match head.as_str() {
                    "REAL" => DOM_INT | DOM_RATIO | DOM_F32 | DOM_F64,
                    "RATIONAL" => DOM_INT | DOM_RATIO,
                    "FLOAT" => DOM_F32 | DOM_F64,
                    "SINGLE-FLOAT" | "SHORT-FLOAT" => DOM_F32,
                    "DOUBLE-FLOAT" | "LONG-FLOAT" => DOM_F64,
                    _ => unreachable!(),
                };
                Ok(Some(Self::real_interval_to_set(
                    domains,
                    lo.as_ref(),
                    hi.as_ref(),
                )))
            }
            "EQL" | "MEMBER" => {
                let mut ints = Vec::new();
                let mut ratios = Vec::new();
                let mut f32s = Vec::new();
                let mut f64s = Vec::new();
                for &v in &parts[1..] {
                    if let Some(n) = self.heap.get_bigint(v) {
                        ints.push((Some(n.clone()), Some(n)));
                    } else if let Some((n, d)) = self.heap.get_rational_big(v) {
                        let r = BigRat::new(n, d);
                        ratios.push(RatioIv {
                            lo: Some((r.clone(), true)),
                            hi: Some((r, true)),
                        });
                    } else if let Some(f) = v.as_f32() {
                        if !f.is_finite() {
                            return Ok(None);
                        }
                        f32s.push((f, f));
                    } else if let Some(f) = self.heap.get_double_f64(v) {
                        if !f.is_finite() {
                            return Ok(None);
                        }
                        f64s.push((f, f));
                    } else {
                        return Ok(None);
                    }
                }
                Ok(Some(RealSet {
                    ints: Self::intset_normalize(ints),
                    ratios: ratio_normalize(ratios),
                    f32s: f32_normalize(f32s),
                    f64s: f64_normalize(f64s),
                }))
            }
            "OR" => {
                let mut acc = RealSet::empty();
                for &sub in &parts[1..] {
                    let Some(s) = self.type_spec_to_realset(sub, depth + 1)? else {
                        return Ok(None);
                    };
                    acc = acc.union(&s);
                }
                Ok(Some(acc))
            }
            "AND" => {
                let mut pos: Option<RealSet> = None;
                let mut negs: Vec<RealSet> = Vec::new();
                let mut others: Vec<Value> = Vec::new();
                for &sub in &parts[1..] {
                    if let Some(s) = self.type_spec_to_realset(sub, depth + 1)? {
                        pos = Some(match pos {
                            None => s,
                            Some(cur) => cur.intersect(&s),
                        });
                    } else if let Some(inner) = self.unwrap_not_type(sub) {
                        if let Some(ns) = self.type_spec_to_realset(inner, depth + 1)? {
                            negs.push(ns);
                        } else {
                            others.push(sub);
                        }
                    } else {
                        others.push(sub);
                    }
                }
                let Some(mut res) = pos else {
                    return Ok(None);
                };
                for neg in negs {
                    res = res.subtract(&neg);
                }
                for other in others {
                    // If `other` is a supertype of `REAL` (e.g. `NUMBER`, `T`, `ATOM`), it does not restrict `res`.
                    let real_sym = self.heap.symbols.intern_cl("REAL");
                    if self.check_subtypep_depth(real_sym, other, depth + 1)?.0 {
                        continue;
                    }
                    // If `other` is disjoint from `REAL`, the intersection is empty.
                    if self.types_are_disjoint(real_sym, other, 0)? {
                        return Ok(Some(RealSet::empty()));
                    }
                    return Ok(None);
                }
                Ok(Some(res))
            }
            _ => Ok(None),
        }
    }

    fn make_and2(&mut self, a: Value, b: Value) -> Value {
        if a == Value::T {
            return b;
        }
        if b == Value::T {
            return a;
        }
        if a.is_nil() || b.is_nil() {
            return Value::NIL;
        }
        let and_sym = self.heap.symbols.intern_cl("AND");
        self.heap.list(&[and_sym, a, b])
    }

    pub(crate) fn make_not1(&mut self, a: Value) -> Value {
        if let Some(inner) = self.unwrap_not_type(a) {
            return inner;
        }
        if a == Value::T {
            return Value::NIL;
        }
        if a.is_nil() {
            return Value::T;
        }
        let not_sym = self.heap.symbols.intern_cl("NOT");
        self.heap.list(&[not_sym, a])
    }

    fn parse_single_cons_rect(&mut self, spec: Value) -> Option<(Value, Value)> {
        if let Some(sr) = spec.as_symbol_raw()
            && self.heap.symbols.name(SymbolId(sr)) == "CONS"
        {
            return Some((Value::T, Value::T));
        }
        let parts = self.heap.list_to_vec(spec).ok()?;
        let head = parts.first().and_then(|v| v.as_symbol_raw())?;
        if self.heap.symbols.name(SymbolId(head)) != "CONS" || parts.len() > 3 {
            return None;
        }
        let norm_arg = |v: Value| -> Value {
            if let Some(sr) = v.as_symbol_raw()
                && self.heap.symbols.name(SymbolId(sr)) == "*"
            {
                Value::T
            } else {
                v
            }
        };
        let car_t = parts.get(1).copied().map_or(Value::T, norm_arg);
        let cdr_t = parts.get(2).copied().map_or(Value::T, norm_arg);
        Some((car_t, cdr_t))
    }

    /// Decompose any pure-`CONS` subtype expression (`CONS`, `(CONS a b)`, `OR`, `AND`, `NOT`,
    /// `EQL`/`MEMBER` of conses) into a finite union of 2D `(car_type, cdr_type)` rectangles.
    pub(crate) fn type_spec_to_cons_rects(
        &mut self,
        raw: Value,
        depth: usize,
    ) -> Result<Option<Vec<(Value, Value)>>, ControlSignal> {
        if depth > 10 {
            return Ok(None);
        }
        let spec = self.expand_type_spec(raw)?;
        if spec.is_nil() {
            return Ok(Some(Vec::new()));
        }
        if let Some((a, b)) = self.parse_single_cons_rect(spec) {
            if self.check_subtypep_depth(a, Value::NIL, depth + 1)?.0
                || self.check_subtypep_depth(b, Value::NIL, depth + 1)?.0
            {
                return Ok(Some(Vec::new()));
            }
            return Ok(Some(vec![(a, b)]));
        }
        let Ok(parts) = self.heap.list_to_vec(spec) else {
            return Ok(None);
        };
        let Some(h) = parts.first().and_then(|v| v.as_symbol_raw()) else {
            return Ok(None);
        };
        match self.heap.symbols.name(SymbolId(h)) {
            "OR" => {
                let mut out = Vec::new();
                for &sub in &parts[1..] {
                    let Some(rs) = self.type_spec_to_cons_rects(sub, depth + 1)? else {
                        return Ok(None);
                    };
                    out.extend(rs);
                    if out.len() > 32 {
                        return Ok(None);
                    }
                }
                Ok(Some(out))
            }
            "AND" => {
                let mut pos: Option<Vec<(Value, Value)>> = None;
                let mut negs: Vec<(Value, Value)> = Vec::new();
                let mut others: Vec<Value> = Vec::new();
                for &sub in &parts[1..] {
                    if let Some(rs) = self.type_spec_to_cons_rects(sub, depth + 1)? {
                        pos = Some(match pos {
                            None => rs,
                            Some(cur) => {
                                let mut next = Vec::new();
                                for (a1, b1) in &cur {
                                    for (a2, b2) in &rs {
                                        let a = self.make_and2(*a1, *a2);
                                        let b = self.make_and2(*b1, *b2);
                                        if !self.check_subtypep_depth(a, Value::NIL, depth + 1)?.0
                                            && !self
                                                .check_subtypep_depth(b, Value::NIL, depth + 1)?
                                                .0
                                        {
                                            next.push((a, b));
                                        }
                                    }
                                }
                                if next.len() > 32 {
                                    return Ok(None);
                                }
                                next
                            }
                        });
                    } else if let Some(inner) = self.unwrap_not_type(sub) {
                        if let Some(nrs) = self.type_spec_to_cons_rects(inner, depth + 1)? {
                            negs.extend(nrs);
                        } else {
                            others.push(sub);
                        }
                    } else {
                        others.push(sub);
                    }
                }
                let Some(mut cur) = pos else {
                    return Ok(None);
                };
                for (c, d) in negs {
                    let mut next = Vec::new();
                    for (a, b) in cur {
                        let a_sub_c = self.check_subtypep_depth(a, c, depth + 1)?.0;
                        let b_sub_d = self.check_subtypep_depth(b, d, depth + 1)?.0;
                        if a_sub_c && b_sub_d {
                            continue;
                        }
                        if !a_sub_c {
                            let nc = self.make_not1(c);
                            let a_diff = self.make_and2(a, nc);
                            if !self.check_subtypep_depth(a_diff, Value::NIL, depth + 1)?.0 {
                                next.push((a_diff, b));
                            }
                        }
                        if !b_sub_d {
                            let nd = self.make_not1(d);
                            let b_diff = self.make_and2(b, nd);
                            if !self.check_subtypep_depth(b_diff, Value::NIL, depth + 1)?.0 {
                                next.push((a, b_diff));
                            }
                        }
                    }
                    if next.len() > 32 {
                        return Ok(None);
                    }
                    cur = next;
                }
                let cons_sym = self.heap.symbols.intern_cl("CONS");
                for other in others {
                    if self.check_subtypep_depth(cons_sym, other, depth + 1)?.0 {
                        continue;
                    }
                    if self.types_are_disjoint(cons_sym, other, 0)? {
                        return Ok(Some(Vec::new()));
                    }
                    return Ok(None);
                }
                Ok(Some(cur))
            }
            _ => Ok(None),
        }
    }

    pub(crate) fn cons_rect_covered_by(
        &mut self,
        car_t: Value,
        cdr_t: Value,
        cover: &[(Value, Value)],
        depth: usize,
    ) -> Result<(bool, bool), ControlSignal> {
        if depth > 14 {
            return Ok((false, false));
        }
        if self.check_subtypep_depth(car_t, Value::NIL, depth + 1)?.0
            || self.check_subtypep_depth(cdr_t, Value::NIL, depth + 1)?.0
        {
            return Ok((true, true));
        }
        if cover.is_empty() {
            let (a_empty, a_val) = self.check_subtypep_depth(car_t, Value::NIL, depth + 1)?;
            let (b_empty, b_val) = self.check_subtypep_depth(cdr_t, Value::NIL, depth + 1)?;
            if a_empty || b_empty {
                return Ok((true, true));
            }
            return Ok((false, a_val && b_val));
        }
        let (cov_car, cov_cdr) = cover[0];
        let rest = &cover[1..];
        let a_sub_c = self.check_subtypep_depth(car_t, cov_car, depth + 1)?.0;
        let b_sub_d = self.check_subtypep_depth(cdr_t, cov_cdr, depth + 1)?.0;
        if a_sub_c && b_sub_d {
            return Ok((true, true));
        }
        let mut all_valid = true;
        if !a_sub_c {
            let not_c = self.make_not1(cov_car);
            let a_diff = self.make_and2(car_t, not_c);
            let (sub, valid) = self.cons_rect_covered_by(a_diff, cdr_t, rest, depth + 1)?;
            if !sub {
                return Ok((false, valid));
            }
            all_valid &= valid;
        }
        if !b_sub_d {
            let not_d = self.make_not1(cov_cdr);
            let b_diff = self.make_and2(cdr_t, not_d);
            let (sub, valid) = self.cons_rect_covered_by(car_t, b_diff, rest, depth + 1)?;
            if !sub {
                return Ok((false, valid));
            }
            all_valid &= valid;
        }
        Ok((true, all_valid))
    }
}
