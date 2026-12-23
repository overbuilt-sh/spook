//! Operations on vectors, by opcode:
//! <https://webassembly.github.io/spec/core/exec/numerics.html>
//!
//! They are written lane by lane, which the compiler turns into the vector
//! instructions of the processor.

use std::array::from_fn;

use super::interpret::{bytes_at, bytes_at_mut, get, get_128, set_128};
use super::{Trap, WINDOW};
use crate::code::Op;
use crate::numeric::{Slot, max32, max64, min32, min64, quiet32, quiet64};

/// A vector as numbers.
trait Lanes: Copy {
    fn of(vector: u128) -> Self;
    fn vector(self) -> u128;
}

macro_rules! lanes {
    ($($ty:ident $count:literal $size:literal)*) => {
        $(impl Lanes for [$ty; $count] {
            #[inline(always)]
            fn of(vector: u128) -> Self {
                let bytes = vector.to_le_bytes();
                let chunks = bytes.as_chunks::<$size>().0;
                from_fn(|i| $ty::from_le_bytes(chunks[i]))
            }

            #[inline(always)]
            fn vector(self) -> u128 {
                let mut bytes = [0; 16];
                for (chunk, lane) in bytes.as_chunks_mut::<$size>().0.iter_mut().zip(self) {
                    *chunk = lane.to_le_bytes();
                }
                u128::from_le_bytes(bytes)
            }
        })*
    };
}
lanes!(i8 16 1 u8 16 1 i16 8 2 u16 8 2 i32 4 4 u32 4 4 i64 2 8 u64 2 8 f32 4 4 f64 2 8);

/// Applies something to each lane, seen as `$ty`.
macro_rules! map {
    ($ty:ident $count:literal, $a:expr, |$x:ident| $body:expr) => {{
        let a = <[$ty; $count]>::of($a);
        from_fn::<_, $count, _>(|i| {
            let $x = a[i];
            $body
        })
        .vector()
    }};
    ($ty:ident $count:literal, $a:expr, $b:expr, |$x:ident, $y:ident| $body:expr) => {{
        let (a, b) = (<[$ty; $count]>::of($a), <[$ty; $count]>::of($b));
        from_fn::<_, $count, _>(|i| {
            let ($x, $y) = (a[i], b[i]);
            $body
        })
        .vector()
    }};
}

/// All bits set in lanes for which something is true.
macro_rules! test {
    ($ty:ident $mask:ident $count:literal, $a:expr, $b:expr, |$x:ident, $y:ident| $body:expr) => {
        map!($ty $count, $a, $b, |$x, $y| if $body { $mask::MAX } else { 0 })
    };
}

/// Makes wider lanes of the lower or upper half of narrow ones.
macro_rules! widen {
    ($from:ident $count:literal => $to:ident $half:literal, $start:expr, $a:expr) => {{
        let a = <[$from; $count]>::of($a);
        from_fn::<_, $half, _>(|i| $to::from(a[$start + i])).vector()
    }};
}

macro_rules! multiply_wide {
    ($from:ident $count:literal => $to:ident $half:literal, $start:expr, $a:expr, $b:expr) => {{
        let (a, b) = (<[$from; $count]>::of($a), <[$from; $count]>::of($b));
        from_fn::<_, $half, _>(|i| $to::from(a[$start + i]).wrapping_mul($to::from(b[$start + i]))).vector()
    }};
}

macro_rules! add_pairs {
    ($from:ident $count:literal => $to:ident $half:literal, $a:expr) => {{
        let a = <[$from; $count]>::of($a);
        from_fn::<_, $half, _>(|i| $to::from(a[2 * i]) + $to::from(a[2 * i + 1])).vector()
    }};
}

macro_rules! narrow {
    ($from:ident $count:literal => $to:ident $double:literal, $a:expr, $b:expr) => {{
        let (a, b) = (<[$from; $count]>::of($a), <[$from; $count]>::of($b));
        let clamp = |x: $from| x.clamp($from::from($to::MIN), $from::from($to::MAX)) as $to;
        from_fn::<_, $double, _>(|i| clamp(if i < $count { a[i] } else { b[i - $count] })).vector()
    }};
}

#[inline(never)]
pub fn unary(opcode: u16, a: u128) -> u128 {
    match opcode {
        77 => !a,
        94 | 95 => {
            if opcode == 94 {
                let a = <[f64; 2]>::of(a);
                [a[0] as f32, a[1] as f32, 0.0, 0.0].vector()
            } else {
                let a = <[f32; 4]>::of(a);
                [f64::from(a[0]), f64::from(a[1])].vector()
            }
        }
        96 => map!(i8 16, a, |x| x.wrapping_abs()),
        97 => map!(i8 16, a, |x| x.wrapping_neg()),
        98 => map!(u8 16, a, |x| x.count_ones() as u8),
        103 => map!(f32 4, a, |x| quiet32(x).ceil()),
        104 => map!(f32 4, a, |x| quiet32(x).floor()),
        105 => map!(f32 4, a, |x| quiet32(x).trunc()),
        106 => map!(f32 4, a, |x| quiet32(x).round_ties_even()),
        116 => map!(f64 2, a, |x| quiet64(x).ceil()),
        117 => map!(f64 2, a, |x| quiet64(x).floor()),
        122 => map!(f64 2, a, |x| quiet64(x).trunc()),
        148 => map!(f64 2, a, |x| quiet64(x).round_ties_even()),
        124 => add_pairs!(i8 16 => i16 8, a),
        125 => add_pairs!(u8 16 => u16 8, a),
        126 => add_pairs!(i16 8 => i32 4, a),
        127 => add_pairs!(u16 8 => u32 4, a),
        128 => map!(i16 8, a, |x| x.wrapping_abs()),
        129 => map!(i16 8, a, |x| x.wrapping_neg()),
        135 => widen!(i8 16 => i16 8, 0, a),
        136 => widen!(i8 16 => i16 8, 8, a),
        137 => widen!(u8 16 => u16 8, 0, a),
        138 => widen!(u8 16 => u16 8, 8, a),
        160 => map!(i32 4, a, |x| x.wrapping_abs()),
        161 => map!(i32 4, a, |x| x.wrapping_neg()),
        167 => widen!(i16 8 => i32 4, 0, a),
        168 => widen!(i16 8 => i32 4, 4, a),
        169 => widen!(u16 8 => u32 4, 0, a),
        170 => widen!(u16 8 => u32 4, 4, a),
        192 => map!(i64 2, a, |x| x.wrapping_abs()),
        193 => map!(i64 2, a, |x| x.wrapping_neg()),
        199 => widen!(i32 4 => i64 2, 0, a),
        200 => widen!(i32 4 => i64 2, 2, a),
        201 => widen!(u32 4 => u64 2, 0, a),
        202 => widen!(u32 4 => u64 2, 2, a),
        224 => map!(u32 4, a, |x| x & 0x7fff_ffff),
        225 => map!(u32 4, a, |x| x ^ 0x8000_0000),
        227 => map!(f32 4, a, |x| x.sqrt()),
        236 => map!(u64 2, a, |x| x & (u64::MAX >> 1)),
        237 => map!(u64 2, a, |x| x ^ (1 << 63)),
        239 => map!(f64 2, a, |x| x.sqrt()),
        248 | 257 => map!(f32 4, a, |x| x as i32),
        249 | 258 => map!(f32 4, a, |x| x as u32),
        250 => map!(i32 4, a, |x| x as f32),
        251 => map!(u32 4, a, |x| x as f32),
        252 | 259 => {
            let a = <[f64; 2]>::of(a);
            [a[0] as i32, a[1] as i32, 0, 0].vector()
        }
        253 | 260 => {
            let a = <[f64; 2]>::of(a);
            [a[0] as u32, a[1] as u32, 0, 0].vector()
        }
        254 => widen!(i32 4 => f64 2, 0, a),
        _ => widen!(u32 4 => f64 2, 0, a),
    }
}

#[inline(never)]
pub fn binary(opcode: u16, a: u128, b: u128) -> u128 {
    match opcode {
        14 | 256 => {
            let lanes = <[u8; 16]>::of(a);
            map!(u8 16, b, |x| if x < 16 { lanes[usize::from(x)] } else { 0 })
        }
        35 => test!(i8 u8 16, a, b, |x, y| x == y),
        36 => test!(i8 u8 16, a, b, |x, y| x != y),
        37 => test!(i8 u8 16, a, b, |x, y| x < y),
        38 => test!(u8 u8 16, a, b, |x, y| x < y),
        39 => test!(i8 u8 16, a, b, |x, y| x > y),
        40 => test!(u8 u8 16, a, b, |x, y| x > y),
        41 => test!(i8 u8 16, a, b, |x, y| x <= y),
        42 => test!(u8 u8 16, a, b, |x, y| x <= y),
        43 => test!(i8 u8 16, a, b, |x, y| x >= y),
        44 => test!(u8 u8 16, a, b, |x, y| x >= y),
        45 => test!(i16 u16 8, a, b, |x, y| x == y),
        46 => test!(i16 u16 8, a, b, |x, y| x != y),
        47 => test!(i16 u16 8, a, b, |x, y| x < y),
        48 => test!(u16 u16 8, a, b, |x, y| x < y),
        49 => test!(i16 u16 8, a, b, |x, y| x > y),
        50 => test!(u16 u16 8, a, b, |x, y| x > y),
        51 => test!(i16 u16 8, a, b, |x, y| x <= y),
        52 => test!(u16 u16 8, a, b, |x, y| x <= y),
        53 => test!(i16 u16 8, a, b, |x, y| x >= y),
        54 => test!(u16 u16 8, a, b, |x, y| x >= y),
        55 => test!(i32 u32 4, a, b, |x, y| x == y),
        56 => test!(i32 u32 4, a, b, |x, y| x != y),
        57 => test!(i32 u32 4, a, b, |x, y| x < y),
        58 => test!(u32 u32 4, a, b, |x, y| x < y),
        59 => test!(i32 u32 4, a, b, |x, y| x > y),
        60 => test!(u32 u32 4, a, b, |x, y| x > y),
        61 => test!(i32 u32 4, a, b, |x, y| x <= y),
        62 => test!(u32 u32 4, a, b, |x, y| x <= y),
        63 => test!(i32 u32 4, a, b, |x, y| x >= y),
        64 => test!(u32 u32 4, a, b, |x, y| x >= y),
        65 => test!(f32 u32 4, a, b, |x, y| x == y),
        66 => test!(f32 u32 4, a, b, |x, y| x != y),
        67 => test!(f32 u32 4, a, b, |x, y| x < y),
        68 => test!(f32 u32 4, a, b, |x, y| x > y),
        69 => test!(f32 u32 4, a, b, |x, y| x <= y),
        70 => test!(f32 u32 4, a, b, |x, y| x >= y),
        71 => test!(f64 u64 2, a, b, |x, y| x == y),
        72 => test!(f64 u64 2, a, b, |x, y| x != y),
        73 => test!(f64 u64 2, a, b, |x, y| x < y),
        74 => test!(f64 u64 2, a, b, |x, y| x > y),
        75 => test!(f64 u64 2, a, b, |x, y| x <= y),
        76 => test!(f64 u64 2, a, b, |x, y| x >= y),
        78 => a & b,
        79 => a & !b,
        80 => a | b,
        81 => a ^ b,
        101 => narrow!(i16 8 => i8 16, a, b),
        102 => narrow!(i16 8 => u8 16, a, b),
        110 => map!(u8 16, a, b, |x, y| x.wrapping_add(y)),
        111 => map!(i8 16, a, b, |x, y| x.saturating_add(y)),
        112 => map!(u8 16, a, b, |x, y| x.saturating_add(y)),
        113 => map!(u8 16, a, b, |x, y| x.wrapping_sub(y)),
        114 => map!(i8 16, a, b, |x, y| x.saturating_sub(y)),
        115 => map!(u8 16, a, b, |x, y| x.saturating_sub(y)),
        118 => map!(i8 16, a, b, |x, y| x.min(y)),
        119 => map!(u8 16, a, b, |x, y| x.min(y)),
        120 => map!(i8 16, a, b, |x, y| x.max(y)),
        121 => map!(u8 16, a, b, |x, y| x.max(y)),
        123 => map!(u8 16, a, b, |x, y| (u16::from(x) + u16::from(y)).div_ceil(2) as u8),
        130 | 273 => map!(i16 8, a, b, |x, y| {
            let product = (i32::from(x) * i32::from(y) + 0x4000) >> 15;
            product.min(i32::from(i16::MAX)) as i16
        }),
        133 => narrow!(i32 4 => i16 8, a, b),
        134 => narrow!(i32 4 => u16 8, a, b),
        142 => map!(u16 8, a, b, |x, y| x.wrapping_add(y)),
        143 => map!(i16 8, a, b, |x, y| x.saturating_add(y)),
        144 => map!(u16 8, a, b, |x, y| x.saturating_add(y)),
        145 => map!(u16 8, a, b, |x, y| x.wrapping_sub(y)),
        146 => map!(i16 8, a, b, |x, y| x.saturating_sub(y)),
        147 => map!(u16 8, a, b, |x, y| x.saturating_sub(y)),
        149 => map!(u16 8, a, b, |x, y| x.wrapping_mul(y)),
        150 => map!(i16 8, a, b, |x, y| x.min(y)),
        151 => map!(u16 8, a, b, |x, y| x.min(y)),
        152 => map!(i16 8, a, b, |x, y| x.max(y)),
        153 => map!(u16 8, a, b, |x, y| x.max(y)),
        155 => map!(u16 8, a, b, |x, y| (u32::from(x) + u32::from(y)).div_ceil(2) as u16),
        156 => multiply_wide!(i8 16 => i16 8, 0, a, b),
        157 => multiply_wide!(i8 16 => i16 8, 8, a, b),
        158 => multiply_wide!(u8 16 => u16 8, 0, a, b),
        159 => multiply_wide!(u8 16 => u16 8, 8, a, b),
        174 => map!(u32 4, a, b, |x, y| x.wrapping_add(y)),
        177 => map!(u32 4, a, b, |x, y| x.wrapping_sub(y)),
        181 => map!(u32 4, a, b, |x, y| x.wrapping_mul(y)),
        182 => map!(i32 4, a, b, |x, y| x.min(y)),
        183 => map!(u32 4, a, b, |x, y| x.min(y)),
        184 => map!(i32 4, a, b, |x, y| x.max(y)),
        185 => map!(u32 4, a, b, |x, y| x.max(y)),
        186 => {
            let (a, b) = (<[i16; 8]>::of(a), <[i16; 8]>::of(b));
            let product = |i: usize| i32::from(a[i]) * i32::from(b[i]);
            from_fn::<_, 4, _>(|i| product(2 * i).wrapping_add(product(2 * i + 1))).vector()
        }
        188 => multiply_wide!(i16 8 => i32 4, 0, a, b),
        189 => multiply_wide!(i16 8 => i32 4, 4, a, b),
        190 => multiply_wide!(u16 8 => u32 4, 0, a, b),
        191 => multiply_wide!(u16 8 => u32 4, 4, a, b),
        206 => map!(u64 2, a, b, |x, y| x.wrapping_add(y)),
        209 => map!(u64 2, a, b, |x, y| x.wrapping_sub(y)),
        213 => map!(u64 2, a, b, |x, y| x.wrapping_mul(y)),
        214 => test!(i64 u64 2, a, b, |x, y| x == y),
        215 => test!(i64 u64 2, a, b, |x, y| x != y),
        216 => test!(i64 u64 2, a, b, |x, y| x < y),
        217 => test!(i64 u64 2, a, b, |x, y| x > y),
        218 => test!(i64 u64 2, a, b, |x, y| x <= y),
        219 => test!(i64 u64 2, a, b, |x, y| x >= y),
        220 => multiply_wide!(i32 4 => i64 2, 0, a, b),
        221 => multiply_wide!(i32 4 => i64 2, 2, a, b),
        222 => multiply_wide!(u32 4 => u64 2, 0, a, b),
        223 => multiply_wide!(u32 4 => u64 2, 2, a, b),
        228 => map!(f32 4, a, b, |x, y| x + y),
        229 => map!(f32 4, a, b, |x, y| x - y),
        230 => map!(f32 4, a, b, |x, y| x * y),
        231 => map!(f32 4, a, b, |x, y| x / y),
        232 | 269 => map!(f32 4, a, b, |x, y| min32(x, y)),
        233 | 270 => map!(f32 4, a, b, |x, y| max32(x, y)),
        234 => map!(f32 4, a, b, |x, y| if y < x { y } else { x }),
        235 => map!(f32 4, a, b, |x, y| if x < y { y } else { x }),
        240 => map!(f64 2, a, b, |x, y| x + y),
        241 => map!(f64 2, a, b, |x, y| x - y),
        242 => map!(f64 2, a, b, |x, y| x * y),
        243 => map!(f64 2, a, b, |x, y| x / y),
        244 | 271 => map!(f64 2, a, b, |x, y| min64(x, y)),
        245 | 272 => map!(f64 2, a, b, |x, y| max64(x, y)),
        246 => map!(f64 2, a, b, |x, y| if y < x { y } else { x }),
        247 => map!(f64 2, a, b, |x, y| if x < y { y } else { x }),
        _ => dot(a, b),
    }
}

/// Adds the products of neighbouring bytes, the second of which have 7 bits.
fn dot(a: u128, b: u128) -> u128 {
    let (a, b) = (<[i8; 16]>::of(a), <[i8; 16]>::of(b));
    let product = |i: usize| i16::from(a[i]) * i16::from(b[i]);
    from_fn::<_, 8, _>(|i| product(2 * i).wrapping_add(product(2 * i + 1))).vector()
}

pub fn ternary(opcode: u16, a: u128, b: u128, c: u128) -> u128 {
    match opcode {
        261 | 262 => {
            let (a, b, c) = (<[f32; 4]>::of(a), <[f32; 4]>::of(b), <[f32; 4]>::of(c));
            let sign = if opcode == 261 { 1.0 } else { -1.0 };
            from_fn::<_, 4, _>(|i| (sign * a[i]).mul_add(b[i], c[i])).vector()
        }
        263 | 264 => {
            let (a, b, c) = (<[f64; 2]>::of(a), <[f64; 2]>::of(b), <[f64; 2]>::of(c));
            let sign = if opcode == 263 { 1.0 } else { -1.0 };
            from_fn::<_, 2, _>(|i| (sign * a[i]).mul_add(b[i], c[i])).vector()
        }
        275 => {
            let pairs = add_pairs!(i16 8 => i32 4, dot(a, b));
            map!(u32 4, pairs, c, |x, y| x.wrapping_add(y))
        }
        // Selecting lanes may as well select bits.
        _ => a & c | b & !c,
    }
}

pub fn shift(opcode: u16, a: u128, count: u32) -> u128 {
    match opcode {
        107 => map!(u8 16, a, |x| x.wrapping_shl(count)),
        108 => map!(i8 16, a, |x| x.wrapping_shr(count)),
        109 => map!(u8 16, a, |x| x.wrapping_shr(count)),
        139 => map!(u16 8, a, |x| x.wrapping_shl(count)),
        140 => map!(i16 8, a, |x| x.wrapping_shr(count)),
        141 => map!(u16 8, a, |x| x.wrapping_shr(count)),
        171 => map!(u32 4, a, |x| x.wrapping_shl(count)),
        172 => map!(i32 4, a, |x| x.wrapping_shr(count)),
        173 => map!(u32 4, a, |x| x.wrapping_shr(count)),
        203 => map!(u64 2, a, |x| x.wrapping_shl(count)),
        204 => map!(i64 2, a, |x| x.wrapping_shr(count)),
        _ => map!(u64 2, a, |x| x.wrapping_shr(count)),
    }
}

/// How many bits a lane has, for the opcodes that splat, extract and replace.
fn lane_bits(opcode: u16) -> u32 {
    match opcode {
        15 | 21..=23 => 8,
        16 | 24..=26 => 16,
        17 | 19 | 27 | 28 | 31 | 32 => 32,
        _ => 64,
    }
}

#[inline(always)]
pub fn splat(opcode: u16, value: u64) -> u128 {
    match opcode {
        15 => [value as u8; 16].vector(),
        16 => [value as u16; 8].vector(),
        17 | 19 => [value as u32; 4].vector(),
        _ => [value; 2].vector(),
    }
}

/// Numbers made of a vector: one of its lanes, or something about all.
#[inline(always)]
pub fn extract(opcode: u16, a: u128, lane: u16) -> u64 {
    macro_rules! mask {
        ($ty:ident $count:literal) => {
            <[$ty; $count]>::of(a).iter().enumerate().map(|(i, x)| u64::from(*x < 0) << i).sum()
        };
    }
    match opcode {
        83 => u64::from(a != 0),
        99 => u64::from(<[u8; 16]>::of(a).iter().all(|x| *x != 0)),
        100 => mask!(i8 16),
        131 => u64::from(<[u16; 8]>::of(a).iter().all(|x| *x != 0)),
        132 => mask!(i16 8),
        163 => u64::from(<[u32; 4]>::of(a).iter().all(|x| *x != 0)),
        164 => mask!(i32 4),
        195 => u64::from(<[u64; 2]>::of(a).iter().all(|x| *x != 0)),
        196 => mask!(i64 2),
        _ => {
            let bits = lane_bits(opcode);
            let value = (a >> (u32::from(lane) * bits)) as u64;
            match opcode {
                21 => i32::from(value as i8).store(),
                24 => i32::from(value as i16).store(),
                _ => value & u64::MAX >> (64 - bits),
            }
        }
    }
}

#[inline(always)]
pub fn replace(opcode: u16, a: u128, value: u64, lane: u16) -> u128 {
    replace_bits(a, value, u32::from(lane), lane_bits(opcode))
}

fn replace_bits(a: u128, value: u64, lane: u32, bits: u32) -> u128 {
    let mask = u128::from(u64::MAX >> (64 - bits)) << (lane * bits);
    a & !mask | u128::from(value) << (lane * bits) & mask
}

pub fn shuffle(a: u128, b: u128, lanes: u128) -> u128 {
    let (a, b) = (a.to_le_bytes(), b.to_le_bytes());
    map!(u8 16, lanes, |lane| {
        let index = usize::from(lane & 15);
        if lane < 16 { a[index] } else { b[index] }
    })
}

/// Loads and stores that are not of a whole vector.
pub fn access(
    memory: &mut [u8],
    slots: &mut [u64; WINDOW],
    op: Op,
    extra: Op,
    offset: u64,
) -> Result<(), Trap> {
    let (opcode, lane, address) = (extra.a, u32::from(extra.b), get(slots, op.b));
    let size = match opcode {
        1..=6 | 10 | 87 | 91 | 93 => 8,
        9 | 86 | 90 | 92 => 4,
        8 | 85 | 89 => 2,
        _ => 1,
    };
    if (88..=91).contains(&opcode) {
        let value = (get_128(slots, op.c) >> (lane * size * 8)) as u64;
        match size {
            1 => *bytes_at_mut(memory, address, offset)? = (value as u8).to_le_bytes(),
            2 => *bytes_at_mut(memory, address, offset)? = (value as u16).to_le_bytes(),
            4 => *bytes_at_mut(memory, address, offset)? = (value as u32).to_le_bytes(),
            _ => *bytes_at_mut(memory, address, offset)? = value.to_le_bytes(),
        }
        return Ok(());
    }
    let value = match size {
        1 => u64::from(u8::from_le_bytes(bytes_at(memory, address, offset)?)),
        2 => u64::from(u16::from_le_bytes(bytes_at(memory, address, offset)?)),
        4 => u64::from(u32::from_le_bytes(bytes_at(memory, address, offset)?)),
        _ => u64::from_le_bytes(bytes_at(memory, address, offset)?),
    };
    let wide = u128::from(value);
    let result = match opcode {
        1 => widen!(i8 16 => i16 8, 0, wide),
        2 => widen!(u8 16 => u16 8, 0, wide),
        3 => widen!(i16 8 => i32 4, 0, wide),
        4 => widen!(u16 8 => u32 4, 0, wide),
        5 => widen!(i32 4 => i64 2, 0, wide),
        6 => widen!(u32 4 => u64 2, 0, wide),
        7..=10 => splat([15, 16, 17, 18][usize::from(opcode - 7)], value),
        92 | 93 => wide,
        _ => replace_bits(get_128(slots, op.c), value, lane, size * 8),
    };
    set_128(slots, op.a, result);
    Ok(())
}
