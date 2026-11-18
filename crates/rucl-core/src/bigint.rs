//! Pure safe Rust arbitrary-precision signed integer (`BigInt`) for RUCL.
//!
//! Uses little-endian base-`2^32` limbs (`u32`) and two's-complement infinite
//! bit semantics for Common Lisp bitwise operators (`LOGAND`, `LOGIOR`,
//! `LOGXOR`, `LOGNOT`, `ASH`, `INTEGER-LENGTH`, `LOGBITP`, `LOGCOUNT`).

use core::cmp::Ordering;
use core::fmt;

/// Arbitrary-precision signed integer.
///
/// Representation invariant:
/// - `limbs` are stored little-endian (`limbs[0]` is least significant, base `2^32`).
/// - No leading zero limbs (`limbs.last() != Some(&0)`).
/// - Zero always has `neg = false` and `limbs.is_empty()`.
#[must_use]
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct BigInt {
    neg: bool,
    limbs: Vec<u32>,
}

impl BigInt {
    pub const ZERO: Self = Self {
        neg: false,
        limbs: Vec::new(),
    };

    #[inline]
    pub fn zero() -> Self {
        Self::ZERO
    }

    #[inline]
    pub fn one() -> Self {
        Self {
            neg: false,
            limbs: vec![1],
        }
    }

    #[inline]
    fn from_parts(neg: bool, mut limbs: Vec<u32>) -> Self {
        while limbs.last() == Some(&0) {
            limbs.pop();
        }
        if limbs.is_empty() {
            Self::ZERO
        } else {
            Self { neg, limbs }
        }
    }

    #[inline]
    pub fn from_u64(n: u64) -> Self {
        if n == 0 {
            Self::ZERO
        } else if u32::try_from(n).is_ok() {
            Self {
                neg: false,
                limbs: vec![n as u32],
            }
        } else {
            Self {
                neg: false,
                limbs: vec![n as u32, (n >> 32) as u32],
            }
        }
    }

    #[inline]
    pub fn from_i64(n: i64) -> Self {
        if n == 0 {
            return Self::ZERO;
        }
        let mag = n.unsigned_abs();
        let mut out = Self::from_u64(mag);
        out.neg = n < 0;
        out
    }

    #[inline]
    pub fn from_u128(n: u128) -> Self {
        if n == 0 {
            return Self::ZERO;
        }
        let mut limbs = Vec::with_capacity(4);
        let mut cur = n;
        while cur > 0 {
            limbs.push((cur & u128::from(u32::MAX)) as u32);
            cur >>= 32;
        }
        Self::from_parts(false, limbs)
    }

    #[inline]
    pub fn from_i128(n: i128) -> Self {
        if n == 0 {
            return Self::ZERO;
        }
        let mut out = Self::from_u128(n.unsigned_abs());
        out.neg = n < 0;
        out
    }

    pub fn to_u128(&self) -> Option<u128> {
        if self.neg || self.limbs.len() > 4 {
            return None;
        }
        let mut acc = 0_u128;
        for (i, &w) in self.limbs.iter().enumerate() {
            acc |= u128::from(w) << (i * 32);
        }
        Some(acc)
    }

    pub fn to_i128(&self) -> Option<i128> {
        if self.limbs.len() > 4 {
            return None;
        }
        let mut mag = 0_u128;
        for (i, &w) in self.limbs.iter().enumerate() {
            mag |= u128::from(w) << (i * 32);
        }
        if self.neg {
            let abs_min = i128::MIN.unsigned_abs();
            match mag.cmp(&abs_min) {
                Ordering::Equal => Some(i128::MIN),
                Ordering::Less => Some(-(mag as i128)),
                Ordering::Greater => None,
            }
        } else {
            i128::try_from(mag).ok()
        }
    }

    pub fn to_i64(&self) -> Option<i64> {
        self.to_i128().and_then(|n| i64::try_from(n).ok())
    }

    #[inline]
    pub fn is_zero(&self) -> bool {
        self.limbs.is_empty()
    }

    #[inline]
    pub fn is_negative(&self) -> bool {
        self.neg && !self.limbs.is_empty()
    }

    #[inline]
    pub fn is_positive(&self) -> bool {
        !self.neg && !self.limbs.is_empty()
    }

    #[inline]
    pub fn is_one(&self) -> bool {
        !self.neg && self.limbs.len() == 1 && self.limbs[0] == 1
    }

    #[inline]
    pub fn is_even(&self) -> bool {
        self.limbs.first().is_none_or(|&w| (w & 1) == 0)
    }

    #[inline]
    pub fn is_odd(&self) -> bool {
        !self.is_even()
    }

    #[inline]
    pub fn signum(&self) -> i8 {
        if self.limbs.is_empty() {
            0
        } else if self.neg {
            -1
        } else {
            1
        }
    }

    #[inline]
    pub fn abs(&self) -> Self {
        if !self.neg {
            self.clone()
        } else {
            Self {
                neg: false,
                limbs: self.limbs.clone(),
            }
        }
    }

    #[inline]
    pub fn neg(&self) -> Self {
        if self.limbs.is_empty() {
            Self::ZERO
        } else {
            Self {
                neg: !self.neg,
                limbs: self.limbs.clone(),
            }
        }
    }

    /// Unsigned magnitude comparison.
    pub fn cmp_abs(&self, other: &Self) -> Ordering {
        cmp_limbs(&self.limbs, &other.limbs)
    }

    pub fn add(&self, other: &Self) -> Self {
        if self.is_zero() {
            return other.clone();
        }
        if other.is_zero() {
            return self.clone();
        }
        if self.neg == other.neg {
            Self::from_parts(self.neg, add_limbs(&self.limbs, &other.limbs))
        } else {
            match cmp_limbs(&self.limbs, &other.limbs) {
                Ordering::Equal => Self::ZERO,
                Ordering::Greater => {
                    Self::from_parts(self.neg, sub_limbs(&self.limbs, &other.limbs))
                }
                Ordering::Less => Self::from_parts(other.neg, sub_limbs(&other.limbs, &self.limbs)),
            }
        }
    }

    pub fn sub(&self, other: &Self) -> Self {
        if other.is_zero() {
            return self.clone();
        }
        if self.is_zero() {
            return other.neg();
        }
        if self.neg != other.neg {
            Self::from_parts(self.neg, add_limbs(&self.limbs, &other.limbs))
        } else {
            match cmp_limbs(&self.limbs, &other.limbs) {
                Ordering::Equal => Self::ZERO,
                Ordering::Greater => {
                    Self::from_parts(self.neg, sub_limbs(&self.limbs, &other.limbs))
                }
                Ordering::Less => Self::from_parts(!self.neg, sub_limbs(&other.limbs, &self.limbs)),
            }
        }
    }

    pub fn mul(&self, other: &Self) -> Self {
        if self.is_zero() || other.is_zero() {
            return Self::ZERO;
        }
        let limbs = mul_limbs(&self.limbs, &other.limbs);
        Self::from_parts(self.neg != other.neg, limbs)
    }

    pub fn mul_u32(&self, rhs: u32) -> Self {
        if self.is_zero() || rhs == 0 {
            return Self::ZERO;
        }
        let mut out = Vec::with_capacity(self.limbs.len() + 1);
        let mut carry = 0_u64;
        for &w in &self.limbs {
            let prod = u64::from(w) * u64::from(rhs) + carry;
            out.push(prod as u32);
            carry = prod >> 32;
        }
        if carry > 0 {
            out.push(carry as u32);
        }
        Self::from_parts(self.neg, out)
    }

    fn add_u32_mag(&mut self, rhs: u32) {
        if rhs == 0 {
            return;
        }
        let mut carry = u64::from(rhs);
        for w in &mut self.limbs {
            let sum = u64::from(*w) + carry;
            *w = sum as u32;
            carry = sum >> 32;
            if carry == 0 {
                return;
            }
        }
        if carry > 0 {
            self.limbs.push(carry as u32);
        }
    }

    /// Truncated division (`q * rhs + r == self`, `r` takes sign of `self`), matching Common Lisp `TRUNCATE`.
    /// Returns `None` if `rhs` is zero.
    pub fn div_rem(&self, rhs: &Self) -> Option<(Self, Self)> {
        if rhs.is_zero() {
            return None;
        }
        if self.is_zero() {
            return Some((Self::ZERO, Self::ZERO));
        }
        let (q_limbs, r_limbs) = div_rem_limbs(&self.limbs, &rhs.limbs);
        let q = Self::from_parts(self.neg != rhs.neg, q_limbs);
        let r = Self::from_parts(self.neg, r_limbs);
        Some((q, r))
    }

    pub fn div_rem_u32(&self, rhs: u32) -> Option<(Self, i64)> {
        if rhs == 0 {
            return None;
        }
        if self.is_zero() {
            return Some((Self::ZERO, 0));
        }
        let (q_limbs, r_u32) = div_rem_limbs_u32(&self.limbs, rhs);
        let q = Self::from_parts(self.neg, q_limbs);
        let rem = if self.neg && r_u32 != 0 {
            -i64::from(r_u32)
        } else {
            i64::from(r_u32)
        };
        Some((q, rem))
    }

    pub fn pow_u32(&self, mut exp: u32) -> Self {
        if exp == 0 {
            return Self::one();
        }
        if self.is_zero() {
            return Self::ZERO;
        }
        let mut base = self.clone();
        let mut acc = Self::one();
        while exp > 0 {
            if (exp & 1) != 0 {
                acc = acc.mul(&base);
            }
            exp >>= 1;
            if exp > 0 {
                base = base.mul(&base);
            }
        }
        acc
    }

    pub fn gcd(&self, other: &Self) -> Self {
        if self.is_zero() {
            return other.abs();
        }
        if other.is_zero() {
            return self.abs();
        }
        if self.limbs.len() <= 4 && other.limbs.len() <= 4 {
            let mut a = limbs_to_u128(&self.limbs);
            let mut b = limbs_to_u128(&other.limbs);
            while b != 0 {
                let r = a % b;
                a = b;
                b = r;
            }
            return Self::from_u128(a);
        }
        let mut a = self.limbs.clone();
        let mut b = other.limbs.clone();
        let tz_a = trailing_zeros_limbs(&a);
        let tz_b = trailing_zeros_limbs(&b);
        let common_tz = tz_a.min(tz_b);
        shr_limbs_in_place(&mut a, tz_a);
        shr_limbs_in_place(&mut b, tz_b);
        loop {
            match cmp_limbs(&a, &b) {
                Ordering::Equal => break,
                Ordering::Greater => std::mem::swap(&mut a, &mut b),
                Ordering::Less => {}
            }
            sub_limbs_in_place(&mut b, &a);
            let tz = trailing_zeros_limbs(&b);
            shr_limbs_in_place(&mut b, tz);
        }
        let res = Self::from_parts(false, a);
        if common_tz > 0 {
            res.shl_bits(common_tz as u32)
        } else {
            res
        }
    }

    pub fn lcm(&self, other: &Self) -> Self {
        if self.is_zero() || other.is_zero() {
            return Self::ZERO;
        }
        let g = self.gcd(other);
        let (q, _) = self.abs().div_rem(&g).expect("gcd of non-zero is non-zero");
        q.mul(&other.abs())
    }

    /// Integer square root (`floor(sqrt(self))`). Returns `None` if negative.
    pub fn isqrt(&self) -> Option<Self> {
        if self.neg {
            return None;
        }
        if self.is_zero() {
            return Some(Self::ZERO);
        }
        if self.is_one() {
            return Some(Self::one());
        }
        let bits = self.bit_length();
        let mut x = Self::one().shl_bits(bits.div_ceil(2));
        loop {
            let (q, _) = self.div_rem(&x)?;
            let next = x.add(&q).shr_bits(1);
            if next >= x {
                return Some(x);
            }
            x = next;
        }
    }

    /// Common Lisp `INTEGER-LENGTH`: number of bits needed to represent `self` in two's complement
    /// (excluding the sign bit).
    pub fn bit_length(&self) -> u32 {
        if self.neg {
            // For negative `n`, Common Lisp defines integer-length(n) == integer-length(-n - 1).
            let mut mag_minus_one = self.limbs.clone();
            sub_u32_in_place(&mut mag_minus_one, 1);
            while mag_minus_one.last() == Some(&0) {
                mag_minus_one.pop();
            }
            limbs_bit_length(&mag_minus_one)
        } else {
            limbs_bit_length(&self.limbs)
        }
    }

    /// Unsigned magnitude bit length.
    fn mag_bit_length(&self) -> u32 {
        limbs_bit_length(&self.limbs)
    }

    /// Common Lisp `LOGBITP`: test bit `idx` in infinite two's complement representation.
    pub fn test_bit(&self, idx: u32) -> bool {
        let limb_idx = (idx / 32) as usize;
        let bit_idx = idx % 32;
        if !self.neg {
            self.limbs
                .get(limb_idx)
                .is_some_and(|&w| ((w >> bit_idx) & 1) != 0)
        } else {
            let word = self.twos_comp_limb(limb_idx);
            ((word >> bit_idx) & 1) != 0
        }
    }

    /// Common Lisp `LOGCOUNT`: count of 1-bits for `n >= 0`, or 0-bits for `n < 0`.
    pub fn logcount(&self) -> u32 {
        if !self.neg {
            self.limbs.iter().map(|w| w.count_ones()).sum()
        } else {
            self.bitnot().logcount()
        }
    }

    #[inline]
    pub fn bitnot(&self) -> Self {
        // ~n == -(n + 1)
        self.add(&Self::one()).neg()
    }

    /// Extract limb `i` of infinite two's complement representation (assuming `self.limbs` represents magnitude).
    fn twos_comp_limb(&self, idx: usize) -> u32 {
        if !self.neg {
            self.limbs.get(idx).copied().unwrap_or(0)
        } else {
            // Two's complement = ~(|n| - 1). Compute (|n| - 1) on the fly by checking
            // whether any lower limb was non-zero.
            let mut borrow = 1_u64;
            let mut out = 0_u32;
            for j in 0..=idx {
                let w = u64::from(self.limbs.get(j).copied().unwrap_or(0));
                if w >= borrow {
                    out = (w - borrow) as u32;
                    borrow = 0;
                    if j < idx {
                        // Remaining words up to `idx` don't experience borrow.
                        out = self.limbs.get(idx).copied().unwrap_or(0);
                        break;
                    }
                } else {
                    out = ((1_u64 << 32) + w - borrow) as u32;
                    borrow = 1;
                }
            }
            !out
        }
    }

    fn twos_comp_vec(&self, min_limbs: usize) -> (Vec<u32>, u32) {
        let len = self.limbs.len().max(min_limbs);
        let mut out = Vec::with_capacity(len);
        if !self.neg {
            out.extend_from_slice(&self.limbs);
            out.resize(len, 0);
            (out, 0)
        } else {
            // -(x) = !(x - 1)
            let mut borrow = 1_u64;
            for i in 0..len {
                let w = u64::from(self.limbs.get(i).copied().unwrap_or(0));
                if w >= borrow {
                    out.push(!((w - borrow) as u32));
                    borrow = 0;
                } else {
                    out.push(!(((1_u64 << 32) + w - borrow) as u32));
                    borrow = 1;
                }
            }
            (out, u32::MAX)
        }
    }

    fn from_twos_comp_vec(mut words: Vec<u32>, sign_ext: u32) -> Self {
        if sign_ext == 0 {
            Self::from_parts(false, words)
        } else {
            // Negative result: magnitude = (~words) + 1
            for w in &mut words {
                *w = !*w;
            }
            let mut out = Self {
                neg: true,
                limbs: words,
            };
            out.add_u32_mag(1);
            Self::from_parts(true, out.limbs)
        }
    }

    pub fn bitand(&self, other: &Self) -> Self {
        let len = self.limbs.len().max(other.limbs.len());
        let (a, sa) = self.twos_comp_vec(len);
        let (b, sb) = other.twos_comp_vec(len);
        let out: Vec<u32> = a.into_iter().zip(b).map(|(x, y)| x & y).collect();
        Self::from_twos_comp_vec(out, sa & sb)
    }

    pub fn bitor(&self, other: &Self) -> Self {
        let len = self.limbs.len().max(other.limbs.len());
        let (a, sa) = self.twos_comp_vec(len);
        let (b, sb) = other.twos_comp_vec(len);
        let out: Vec<u32> = a.into_iter().zip(b).map(|(x, y)| x | y).collect();
        Self::from_twos_comp_vec(out, sa | sb)
    }

    pub fn bitxor(&self, other: &Self) -> Self {
        let len = self.limbs.len().max(other.limbs.len());
        let (a, sa) = self.twos_comp_vec(len);
        let (b, sb) = other.twos_comp_vec(len);
        let out: Vec<u32> = a.into_iter().zip(b).map(|(x, y)| x ^ y).collect();
        Self::from_twos_comp_vec(out, sa ^ sb)
    }

    pub fn shl_bits(&self, bits: u32) -> Self {
        if self.is_zero() || bits == 0 {
            return self.clone();
        }
        let word_shift = (bits / 32) as usize;
        let bit_shift = bits % 32;
        let mut out = vec![0_u32; word_shift];
        if bit_shift == 0 {
            out.extend_from_slice(&self.limbs);
        } else {
            let mut carry = 0_u32;
            for &w in &self.limbs {
                out.push((w << bit_shift) | carry);
                carry = w >> (32 - bit_shift);
            }
            if carry != 0 {
                out.push(carry);
            }
        }
        Self::from_parts(self.neg, out)
    }

    /// Arithmetic shift right (`floor(self / 2^bits)`), matching Common Lisp `(ASH n (- bits))`.
    pub fn shr_bits(&self, bits: u32) -> Self {
        if bits == 0 || self.is_zero() {
            return self.clone();
        }
        let word_shift = (bits / 32) as usize;
        let bit_shift = bits % 32;
        if word_shift >= self.limbs.len() {
            return if self.neg {
                Self::from_i64(-1)
            } else {
                Self::ZERO
            };
        }
        let had_dropped_nonzero = self.limbs[..word_shift].iter().any(|&w| w != 0)
            || (bit_shift != 0 && (self.limbs[word_shift] & ((1_u32 << bit_shift) - 1)) != 0);

        let mut out = Vec::with_capacity(self.limbs.len() - word_shift);
        if bit_shift == 0 {
            out.extend_from_slice(&self.limbs[word_shift..]);
        } else {
            let mut i = word_shift;
            while i < self.limbs.len() {
                let lo = self.limbs[i] >> bit_shift;
                let hi = self.limbs.get(i + 1).map_or(0, |&w| w << (32 - bit_shift));
                out.push(lo | hi);
                i += 1;
            }
        }
        let mut res = Self::from_parts(self.neg, out);
        if self.neg && had_dropped_nonzero {
            if res.is_zero() {
                return Self::from_i64(-1);
            }
            res.add_u32_mag(1);
        }
        res
    }

    pub fn from_str_radix(s: &str, radix: u32) -> Option<Self> {
        if !(2..=36).contains(&radix) {
            return None;
        }
        let s = s.trim();
        let (neg, digits) = if let Some(rest) = s.strip_prefix('-') {
            (true, rest)
        } else if let Some(rest) = s.strip_prefix('+') {
            (false, rest)
        } else {
            (false, s)
        };
        if digits.is_empty() {
            return None;
        }
        // Group digits so chunk_base <= u32::MAX (e.g., 9 digits in base 10: 10^9).
        let (chunk_len, _chunk_base) = radix_chunk_params(radix);
        let mut acc = Self::ZERO;
        let mut chunk_val = 0_u32;
        let mut chunk_mul = 1_u32;
        let mut count = 0_usize;
        for b in digits.bytes() {
            let d = (b as char).to_digit(radix)?;
            chunk_val = chunk_val * radix + d;
            chunk_mul *= radix;
            count += 1;
            if count == chunk_len {
                acc = acc.mul_u32(chunk_mul);
                acc.add_u32_mag(chunk_val);
                chunk_val = 0;
                chunk_mul = 1;
                count = 0;
            }
        }
        if count > 0 {
            acc = acc.mul_u32(chunk_mul);
            acc.add_u32_mag(chunk_val);
        }
        acc.neg = neg && !acc.is_zero();
        Some(acc)
    }

    pub fn to_radix_string(&self, radix: u32, uppercase: bool) -> String {
        assert!((2..=36).contains(&radix), "radix must be 2..=36");
        if self.is_zero() {
            return "0".to_string();
        }
        let mut mag = self.abs();
        let mut chunks = Vec::new();
        let (chunk_len, chunk_base) = radix_chunk_params(radix);
        while !mag.is_zero() {
            let (q, rem) = mag.div_rem_u32(chunk_base).expect("chunk_base > 0");
            chunks.push(rem as u32);
            mag = q;
        }
        let mut out = String::new();
        if self.neg {
            out.push('-');
        }
        let top = chunks.pop().unwrap_or(0);
        push_u32_radix(&mut out, top, radix, uppercase, 0);
        for &c in chunks.iter().rev() {
            push_u32_radix(&mut out, c, radix, uppercase, chunk_len);
        }
        out
    }

    /// Convert to IEEE-754 `f64` cleanly without intermediate `inf` overflow unless the magnitude
    /// truly exceeds `f64::MAX`.
    pub fn to_f64(&self) -> f64 {
        if self.is_zero() {
            return 0.0;
        }
        if let Some(n) = self.to_i128() {
            return n as f64;
        }
        let sign = if self.neg { -1.0 } else { 1.0 };
        let bits = self.mag_bit_length() as i32;
        if bits > 1024 {
            return sign * f64::INFINITY;
        }
        // Extract top 60 bits for round-to-even fidelity.
        let shift = (bits - 60).max(0) as u32;
        let top = self.abs().shr_bits(shift);
        let mut val = top.to_u128().unwrap_or(0) as f64;
        if shift > 0 {
            val = ldexp_f64(val, shift as i32);
        }
        sign * val
    }
}

/// Convert an exact rational `num / den` (`den != 0`) to `f64` without overflow/NaN artifacts
/// even when both `num` and `den` exceed `f64::MAX` (`~1.8e308`).
pub fn ratio_to_f64(num: &BigInt, den: &BigInt) -> f64 {
    if num.is_zero() {
        return 0.0;
    }
    let neg = num.is_negative() != den.is_negative();
    let sign = if neg { -1.0 } else { 1.0 };
    let n_abs = num.abs();
    let d_abs = den.abs();

    // Fast path if both fit cleanly in `i128` without precision loss beyond IEEE-754 double bounds.
    if let (Some(n), Some(d)) = (n_abs.to_u128(), d_abs.to_u128())
        && (n as f64).is_finite()
        && (d as f64).is_finite()
    {
        return sign * ((n as f64) / (d as f64));
    }

    let nbits = n_abs.mag_bit_length() as i32;
    let dbits = d_abs.mag_bit_length() as i32;
    let exp_diff = nbits - dbits;
    if exp_diff > 1025 {
        return sign * f64::INFINITY;
    }
    if exp_diff < -1080 {
        return sign * 0.0;
    }

    // Align so quotient has ~60 significant bits, allowing accurate rounding to 53-bit IEEE-754.
    let shift = 60 - exp_diff;
    let (scaled_n, scaled_d) = if shift >= 0 {
        (n_abs.shl_bits(shift as u32), d_abs)
    } else {
        (n_abs, d_abs.shl_bits((-shift) as u32))
    };
    let (q, rem) = scaled_n.div_rem(&scaled_d).expect("denominator > 0");
    let mut q_u128 = q.to_u128().unwrap_or(0);
    // Sticky bit in LSB if exact remainder is non-zero so `f64` conversion rounds properly.
    if !rem.is_zero() {
        q_u128 |= 1;
    }
    let f = ldexp_f64(q_u128 as f64, -shift);
    sign * f
}

fn ldexp_f64(mut val: f64, mut exp: i32) -> f64 {
    while exp > 512 {
        val *= 2_f64.powi(512);
        exp -= 512;
        if val.is_infinite() {
            return val;
        }
    }
    while exp < -512 {
        val *= 2_f64.powi(-512);
        exp += 512;
        if val == 0.0 {
            return 0.0;
        }
    }
    val * 2_f64.powi(exp)
}

impl Ord for BigInt {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self.is_zero(), other.is_zero()) {
            (true, true) => Ordering::Equal,
            (true, false) => {
                if other.neg {
                    Ordering::Greater
                } else {
                    Ordering::Less
                }
            }
            (false, true) => {
                if self.neg {
                    Ordering::Less
                } else {
                    Ordering::Greater
                }
            }
            (false, false) => match (self.neg, other.neg) {
                (true, false) => Ordering::Less,
                (false, true) => Ordering::Greater,
                (false, false) => cmp_limbs(&self.limbs, &other.limbs),
                (true, true) => cmp_limbs(&other.limbs, &self.limbs),
            },
        }
    }
}

impl PartialOrd for BigInt {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for BigInt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_radix_string(10, true))
    }
}

fn radix_chunk_params(radix: u32) -> (usize, u32) {
    let mut len = 1_usize;
    let mut base = radix;
    while let Some(next) = base.checked_mul(radix) {
        if next > u32::MAX / radix {
            base = next;
            len += 1;
            break;
        }
        base = next;
        len += 1;
    }
    (len, base)
}

fn push_u32_radix(out: &mut String, mut val: u32, radix: u32, uppercase: bool, min_width: usize) {
    let mut buf = [b'0'; 32];
    let mut i = buf.len();
    if val == 0 {
        i -= 1;
        buf[i] = b'0';
    } else {
        while val > 0 {
            let d = (val % radix) as u8;
            val /= radix;
            i -= 1;
            buf[i] = if d < 10 {
                b'0' + d
            } else if uppercase {
                b'A' + (d - 10)
            } else {
                b'a' + (d - 10)
            };
        }
    }
    let digits = &buf[i..];
    for _ in digits.len()..min_width {
        out.push('0');
    }
    for &b in digits {
        out.push(b as char);
    }
}

fn limbs_bit_length(limbs: &[u32]) -> u32 {
    let Some(&top) = limbs.last() else {
        return 0;
    };
    let lower_bits = ((limbs.len() - 1) * 32) as u32;
    lower_bits + (32 - top.leading_zeros())
}

fn sub_u32_in_place(limbs: &mut [u32], rhs: u32) {
    let mut borrow = u64::from(rhs);
    for w in limbs {
        let cur = u64::from(*w);
        if cur >= borrow {
            *w = (cur - borrow) as u32;
            return;
        }
        *w = ((1_u64 << 32) + cur - borrow) as u32;
        borrow = 1;
    }
}

fn cmp_limbs(a: &[u32], b: &[u32]) -> Ordering {
    let alen = trim_len(a);
    let blen = trim_len(b);
    if alen != blen {
        return alen.cmp(&blen);
    }
    for i in (0..alen).rev() {
        if a[i] != b[i] {
            return a[i].cmp(&b[i]);
        }
    }
    Ordering::Equal
}

#[inline]
fn trim_len(limbs: &[u32]) -> usize {
    let mut n = limbs.len();
    while n > 0 && limbs[n - 1] == 0 {
        n -= 1;
    }
    n
}

fn add_limbs(a: &[u32], b: &[u32]) -> Vec<u32> {
    let len = a.len().max(b.len());
    let mut out = Vec::with_capacity(len + 1);
    let mut carry = 0_u64;
    for i in 0..len {
        let x = u64::from(a.get(i).copied().unwrap_or(0));
        let y = u64::from(b.get(i).copied().unwrap_or(0));
        let sum = x + y + carry;
        out.push(sum as u32);
        carry = sum >> 32;
    }
    if carry > 0 {
        out.push(carry as u32);
    }
    out
}

/// Assumes magnitude `a >= b`.
fn sub_limbs(a: &[u32], b: &[u32]) -> Vec<u32> {
    let mut out = Vec::with_capacity(a.len());
    let mut borrow = 0_u64;
    for (i, &limb_a) in a.iter().enumerate() {
        let x = u64::from(limb_a);
        let y = u64::from(b.get(i).copied().unwrap_or(0)) + borrow;
        if x >= y {
            out.push((x - y) as u32);
            borrow = 0;
        } else {
            out.push(((1_u64 << 32) + x - y) as u32);
            borrow = 1;
        }
    }
    out
}

fn mul_limbs(a: &[u32], b: &[u32]) -> Vec<u32> {
    let alen = trim_len(a);
    let blen = trim_len(b);
    if alen == 0 || blen == 0 {
        return Vec::new();
    }
    let mut out = vec![0_u32; alen + blen];
    for (i, &x) in a[..alen].iter().enumerate() {
        let mut carry = 0_u64;
        for (j, &y) in b[..blen].iter().enumerate() {
            let prod = u64::from(x) * u64::from(y) + u64::from(out[i + j]) + carry;
            out[i + j] = prod as u32;
            carry = prod >> 32;
        }
        out[i + blen] = (u64::from(out[i + blen]) + carry) as u32;
    }
    out
}

fn div_rem_limbs_u32(a: &[u32], d: u32) -> (Vec<u32>, u32) {
    let alen = trim_len(a);
    if alen == 0 {
        return (Vec::new(), 0);
    }
    let mut q = vec![0_u32; alen];
    let mut rem = 0_u64;
    let d64 = u64::from(d);
    for i in (0..alen).rev() {
        let cur = (rem << 32) | u64::from(a[i]);
        q[i] = (cur / d64) as u32;
        rem = cur % d64;
    }
    (q, rem as u32)
}

/// Knuth Algorithm D (base `2^32`) unsigned division `lhs = quot * rhs + rem`.
fn div_rem_limbs(lhs: &[u32], rhs: &[u32]) -> (Vec<u32>, Vec<u32>) {
    let alen = trim_len(lhs);
    let blen = trim_len(rhs);
    debug_assert!(blen > 0);
    match cmp_limbs(&lhs[..alen], &rhs[..blen]) {
        Ordering::Less => return (Vec::new(), lhs[..alen].to_vec()),
        Ordering::Equal => return (vec![1], Vec::new()),
        Ordering::Greater => {}
    }
    if blen == 1 {
        let (quot, rem_u32) = div_rem_limbs_u32(&lhs[..alen], rhs[0]);
        return (
            quot,
            if rem_u32 == 0 {
                Vec::new()
            } else {
                vec![rem_u32]
            },
        );
    }

    // D1: Normalize so high bit of `div_limbs[div_len - 1]` is 1.
    let shift = rhs[blen - 1].leading_zeros();
    let div_limbs = shl_limbs_small(&rhs[..blen], shift);
    let mut num_limbs = shl_limbs_small(&lhs[..alen], shift);
    let div_len = blen;
    let num_len = alen;
    num_limbs.resize(num_len + 1, 0);

    let mut quot = vec![0_u32; num_len - div_len + 1];
    let v_top = u64::from(div_limbs[div_len - 1]);
    let v_second = u64::from(div_limbs[div_len - 2]);
    const BASE: u64 = 1_u64 << 32;

    // D2-D7: Main quotient estimation loop.
    for j in (0..=(num_len - div_len)).rev() {
        let hi2 = (u64::from(num_limbs[j + div_len]) << 32) | u64::from(num_limbs[j + div_len - 1]);
        let mut qhat = hi2 / v_top;
        let mut rhat = hi2 % v_top;

        loop {
            let next_u = (rhat << 32) | u64::from(num_limbs[j + div_len - 2]);
            if qhat >= BASE || (qhat * v_second) > next_u {
                qhat -= 1;
                rhat += v_top;
                if rhat >= BASE {
                    break;
                }
            } else {
                break;
            }
        }

        // D4: Multiply and subtract `qhat * div_limbs` from `num_limbs[j..=j+div_len]`.
        let borrow = mul_sub_at(&mut num_limbs[j..=j + div_len], &div_limbs, qhat);
        if borrow {
            // D6: Quotient estimate was 1 too large — decrement and add `div_limbs` back.
            qhat -= 1;
            add_at(&mut num_limbs[j..=j + div_len], &div_limbs);
        }
        quot[j] = qhat as u32;
    }

    // D8: Unnormalize remainder `num_limbs[0..div_len]`.
    let rem = shr_limbs_small(&num_limbs[..div_len], shift);
    (quot, rem)
}

fn shl_limbs_small(limbs: &[u32], shift: u32) -> Vec<u32> {
    if shift == 0 {
        return limbs.to_vec();
    }
    let mut out = Vec::with_capacity(limbs.len() + 1);
    let mut carry = 0_u32;
    for &w in limbs {
        out.push((w << shift) | carry);
        carry = w >> (32 - shift);
    }
    if carry != 0 {
        out.push(carry);
    }
    out
}

fn shr_limbs_small(limbs: &[u32], shift: u32) -> Vec<u32> {
    if shift == 0 {
        return limbs.to_vec();
    }
    let mut out = Vec::with_capacity(limbs.len());
    for i in 0..limbs.len() {
        let lo = limbs[i] >> shift;
        let hi = limbs.get(i + 1).map_or(0, |&w| w << (32 - shift));
        out.push(lo | hi);
    }
    while out.last() == Some(&0) {
        out.pop();
    }
    out
}

fn limbs_to_u128(limbs: &[u32]) -> u128 {
    let mut val = 0_u128;
    for (i, &w) in limbs.iter().take(4).enumerate() {
        val |= u128::from(w) << (i * 32);
    }
    val
}

fn trailing_zeros_limbs(limbs: &[u32]) -> usize {
    for (i, &w) in limbs.iter().enumerate() {
        if w != 0 {
            return i * 32 + w.trailing_zeros() as usize;
        }
    }
    0
}

fn shr_limbs_in_place(limbs: &mut Vec<u32>, shift: usize) {
    if shift == 0 || limbs.is_empty() {
        return;
    }
    let word_shift = shift / 32;
    let bit_shift = (shift % 32) as u32;
    if word_shift >= limbs.len() {
        limbs.clear();
        return;
    }
    if word_shift > 0 {
        limbs.drain(..word_shift);
    }
    if bit_shift > 0 {
        for i in 0..limbs.len() {
            let lo = limbs[i] >> bit_shift;
            let hi = limbs.get(i + 1).map_or(0, |&w| w << (32 - bit_shift));
            limbs[i] = lo | hi;
        }
    }
    while limbs.last() == Some(&0) {
        limbs.pop();
    }
}

/// Computes `a -= b` in-place assuming `a >= b`.
fn sub_limbs_in_place(a: &mut Vec<u32>, b: &[u32]) {
    let mut borrow = 0_i64;
    for (i, ai) in a.iter_mut().enumerate() {
        let bi = b.get(i).copied().unwrap_or(0);
        let diff = i64::from(*ai) - i64::from(bi) - borrow;
        if diff < 0 {
            *ai = (diff + (1_i64 << 32)) as u32;
            borrow = 1;
        } else {
            *ai = diff as u32;
            borrow = 0;
        }
    }
    while a.last() == Some(&0) {
        a.pop();
    }
}

/// Subtract `qhat * v` from `u_slice` (`len = v.len() + 1`); returns true if final borrow occurred.
fn mul_sub_at(u_slice: &mut [u32], v: &[u32], qhat: u64) -> bool {
    let mut carry = 0_u64;
    let mut borrow = 0_i64;
    for (i, &vi) in v.iter().enumerate() {
        let prod = qhat * u64::from(vi) + carry;
        carry = prod >> 32;
        let prod_lo = (prod & 0xFFFF_FFFF) as i64;
        let diff = i64::from(u_slice[i]) - prod_lo + borrow;
        u_slice[i] = diff.rem_euclid(1_i64 << 32) as u32;
        borrow = diff.div_euclid(1_i64 << 32);
    }
    let idx = v.len();
    let diff = i64::from(u_slice[idx]) - (carry as i64) + borrow;
    u_slice[idx] = diff.rem_euclid(1_i64 << 32) as u32;
    diff < 0
}

fn add_at(u_slice: &mut [u32], v: &[u32]) {
    let mut carry = 0_u64;
    for (i, &vi) in v.iter().enumerate() {
        let sum = u64::from(u_slice[i]) + u64::from(vi) + carry;
        u_slice[i] = sum as u32;
        carry = sum >> 32;
    }
    let idx = v.len();
    let sum = u64::from(u_slice[idx]) + carry;
    u_slice[idx] = sum as u32;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bigint_pow10_50_and_knuth_div() {
        let ten = BigInt::from_i64(10);
        let e50 = ten.pow_u32(50);
        assert_eq!(
            e50.to_string(),
            "100000000000000000000000000000000000000000000000000"
        );
        let prod = BigInt::from_i64(10)
            .pow_u32(25)
            .mul(&BigInt::from_i64(10).pow_u32(25));
        assert_eq!(prod, e50);

        let a = BigInt::from_str_radix(
            "12345678901234567890123456789012345678901234567890987654321",
            10,
        )
        .unwrap();
        let b = BigInt::from_str_radix("98765432109876543210987654321", 10).unwrap();
        let (q, r) = a.div_rem(&b).unwrap();
        assert_eq!(q.mul(&b).add(&r), a);
        assert!(r < b && !r.is_negative());
    }

    #[test]
    fn bigint_bitwise_and_ratio_to_f64() {
        let b200 = BigInt::one().shl_bits(200);
        assert_eq!(b200, BigInt::from_i64(2).pow_u32(200));
        assert_eq!(b200.bit_length(), 201);
        assert!(b200.test_bit(200));
        assert!(!b200.test_bit(199));

        let neg = BigInt::from_i64(-5);
        assert_eq!(neg.shr_bits(1), BigInt::from_i64(-3));
        assert_eq!(neg.bit_length(), 3);
        assert_eq!(neg.logcount(), 1);
        assert_eq!(neg.bitnot(), BigInt::from_i64(4));

        // 5.2d50 exact rational -> f64
        let e49 = BigInt::from_i64(10).pow_u32(49);
        let num = BigInt::from_i64(52).mul(&e49);
        let f = ratio_to_f64(&num, &BigInt::one());
        assert_eq!(f, 5.2e50_f64);

        // Ratio where both num and den exceed f64::MAX (~10^400)
        let huge_n = BigInt::from_i64(10).pow_u32(400).mul(&BigInt::from_i64(52));
        let huge_d = BigInt::from_i64(10).pow_u32(401);
        let f2 = ratio_to_f64(&huge_n, &huge_d);
        assert!((f2 - 5.2_f64).abs() < 1e-12);
    }
}
