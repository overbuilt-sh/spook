//! Numeric operations that need more than an operator.
//! <https://webassembly.github.io/spec/core/exec/numerics.html>

use crate::exec::Trap;

/// A value that takes one slot. Numbers of 32 bits have zeros above them.
pub trait Slot {
    fn load(bits: u64) -> Self;
    fn store(self) -> u64;
}

macro_rules! slots {
    ($($ty:ty: $bits:ident $load:expr, $value:ident $store:expr;)*) => {
        $(impl Slot for $ty {
            #[inline(always)]
            fn load($bits: u64) -> Self {
                $load
            }
            #[inline(always)]
            fn store(self) -> u64 {
                let $value = self;
                $store
            }
        })*
    };
}
slots! {
    u32: bits bits as u32, value u64::from(value);
    i32: bits bits as i32, value u64::from(value as u32);
    u64: bits bits, value value;
    i64: bits bits as i64, value value as u64;
    f32: bits f32::from_bits(bits as u32), value u64::from(value.to_bits());
    f64: bits f64::from_bits(bits), value value.to_bits();
    bool: bits bits != 0, value u64::from(value);
}

/// Rounding may keep a signalling NaN as it is, arithmetic does not.
#[inline(always)]
pub fn quiet32(a: f32) -> f32 {
    if a.is_nan() { a + a } else { a }
}

#[inline(always)]
pub fn quiet64(a: f64) -> f64 {
    if a.is_nan() { a + a } else { a }
}

macro_rules! extremes {
    ($min:ident $max:ident $ty:ty) => {
        #[inline(always)]
        pub fn $min(a: $ty, b: $ty) -> $ty {
            if a < b {
                a
            } else if b < a {
                b
            } else if a == b {
                // Zeros are equal, but the negative one is less.
                <$ty>::from_bits(a.to_bits() | b.to_bits())
            } else {
                a + b
            }
        }

        #[inline(always)]
        pub fn $max(a: $ty, b: $ty) -> $ty {
            if a > b {
                a
            } else if b > a {
                b
            } else if a == b {
                <$ty>::from_bits(a.to_bits() & b.to_bits())
            } else {
                a + b
            }
        }
    };
}
extremes!(min32 max32 f32);
extremes!(min64 max64 f64);

#[cold]
pub fn divided(by_zero: bool) -> Trap {
    if by_zero { Trap::DivideByZero } else { Trap::IntegerOverflow }
}

#[inline(always)]
pub fn remainder<T>(is_defined: bool, rest: impl FnOnce() -> T) -> Result<T, Trap> {
    if is_defined { Ok(rest()) } else { Err(Trap::DivideByZero) }
}

#[cold]
fn not_an_integer(a: f64) -> Trap {
    if a.is_nan() { Trap::InvalidConversion } else { Trap::IntegerOverflow }
}

macro_rules! truncate {
    ($name:ident $ty:ty, $above:expr, $below:expr) => {
        #[inline(always)]
        pub fn $name(a: f64) -> Result<$ty, Trap> {
            if a > $above && a < $below { Ok(a as $ty) } else { Err(not_an_integer(a)) }
        }
    };
}
truncate!(trunc_i32 i32, -2_147_483_649.0, 2_147_483_648.0);
truncate!(trunc_u32 u32, -1.0, 4_294_967_296.0);
// There is no number between this and the least integer.
truncate!(trunc_i64 i64, -9_223_372_036_854_777_856.0, 9_223_372_036_854_775_808.0);
truncate!(trunc_u64 u64, -1.0, 18_446_744_073_709_551_616.0);
