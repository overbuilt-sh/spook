//! Numeric instructions, for which most operations have a twin that takes a
//! small constant.

use super::operand::{Operand, Place};
use super::*;
use crate::code::numeric_ops;

/// The type of values that an operation in [`numeric_ops`] has as another.
macro_rules! value_type {
    (u32) => {
        ValType::I32
    };
    (i32) => {
        ValType::I32
    };
    (bool) => {
        ValType::I32
    };
    (u64) => {
        ValType::I64
    };
    (i64) => {
        ValType::I64
    };
    (f32) => {
        ValType::F32
    };
    (f64) => {
        ValType::F64
    };
}

macro_rules! define_tables {
    (
        unary { $($o1:literal $unary:ident ($a1:ident: $p1:ident) -> $r1:ident $b1:block)* }
        binary { $($o2:literal $binary:ident ($a2:ident: $p2:ident, $c2:ident: $q2:ident) -> $r2:ident $b2:block)* }
        immediate { $($t3:tt)* }
        compare { $($compare:ident $branch:ident ($($p4:tt)*) $b4:block)* }
        compare_immediate { $($compare_i:ident $branch_i:ident ($($p5:tt)*) $b5:block)* }
        load { $($o6:literal $load:ident $load_far:ident $t6:ident ($x6:ident: [u8; $n6:literal]) $b6:block)* }
        store { $($o7:literal $store:ident $store_far:ident $t7:ident $n7:literal)* }
    ) => {
        fn unary(opcode: u32) -> Option<(Code, ValType, ValType)> {
            Some(match opcode {
                $($o1 => (Code::$unary, value_type!($p1), value_type!($r1)),)*
                _ => return None,
            })
        }

        fn binary(opcode: u32) -> Option<(Code, ValType, ValType)> {
            Some(match opcode {
                $($o2 => (Code::$binary, value_type!($p2), value_type!($r2)),)*
                _ => return None,
            })
        }

        /// The operation that branches on a comparison.
        pub fn branch_on(code: Code) -> Option<Code> {
            Some(match code {
                $(Code::$compare => Code::$branch,)*
                $(Code::$compare_i => Code::$branch_i,)*
                _ => return None,
            })
        }

        /// The operation, the one for large offsets, the type of the value
        /// and its size in memory.
        pub fn memory(opcode: u8) -> Option<(Code, Code, ValType, u32)> {
            Some(match opcode {
                $($o6 => (Code::$load, Code::$load_far, ValType::$t6, $n6),)*
                $($o7 => (Code::$store, Code::$store_far, ValType::$t7, $n7),)*
                _ => return None,
            })
        }
    };
}
numeric_ops!(define_tables);

/// The comparison that is true when another is not.
pub fn inverse(op: Op) -> Op {
    let swapped = |code| Op { code, a: op.a, b: op.c, c: op.b };
    let same = |code| Op { code, ..op };
    match op.code {
        Code::I32Eq => same(Code::I32Ne),
        Code::I32Ne => same(Code::I32Eq),
        Code::I32LtS => swapped(Code::I32LeS),
        Code::I32LtU => swapped(Code::I32LeU),
        Code::I32LeS => swapped(Code::I32LtS),
        Code::I32LeU => swapped(Code::I32LtU),
        Code::I64Eq => same(Code::I64Ne),
        Code::I64Ne => same(Code::I64Eq),
        Code::I64LtS => swapped(Code::I64LeS),
        Code::I64LtU => swapped(Code::I64LeU),
        Code::I64LeS => swapped(Code::I64LtS),
        Code::I64LeU => swapped(Code::I64LtU),
        Code::I32EqImm => same(Code::I32NeImm),
        Code::I32NeImm => same(Code::I32EqImm),
        Code::I32LtSImm => same(Code::I32GeSImm),
        Code::I32LtUImm => same(Code::I32GeUImm),
        Code::I32GtSImm => same(Code::I32LeSImm),
        Code::I32GtUImm => same(Code::I32LeUImm),
        Code::I32LeSImm => same(Code::I32GtSImm),
        Code::I32LeUImm => same(Code::I32GtUImm),
        Code::I32GeSImm => same(Code::I32LtSImm),
        Code::I32GeUImm => same(Code::I32LtUImm),
        Code::I64EqImm => same(Code::I64NeImm),
        Code::I64NeImm => same(Code::I64EqImm),
        Code::I64LtSImm => same(Code::I64GeSImm),
        Code::I64LtUImm => same(Code::I64GeUImm),
        Code::I64GtSImm => same(Code::I64LeSImm),
        Code::I64GtUImm => same(Code::I64LeUImm),
        Code::I64LeSImm => same(Code::I64GtSImm),
        Code::I64LeUImm => same(Code::I64GtUImm),
        Code::I64GeSImm => same(Code::I64LtSImm),
        Code::I64GeUImm => same(Code::I64LtUImm),
        _ => op,
    }
}

/// The twin with a constant on the right, and the one with it on the left.
fn with_constant(code: Code) -> (Option<Code>, Option<Code>) {
    use Code::*;
    match code {
        I32Add => (Some(I32AddImm), Some(I32AddImm)),
        I32Mul => (Some(I32MulImm), Some(I32MulImm)),
        I32And => (Some(I32AndImm), Some(I32AndImm)),
        I32Or => (Some(I32OrImm), Some(I32OrImm)),
        I32Xor => (Some(I32XorImm), Some(I32XorImm)),
        I32Shl => (Some(I32ShlImm), None),
        I32ShrS => (Some(I32ShrSImm), None),
        I32ShrU => (Some(I32ShrUImm), None),
        I64Add => (Some(I64AddImm), Some(I64AddImm)),
        I64Mul => (Some(I64MulImm), Some(I64MulImm)),
        I64And => (Some(I64AndImm), Some(I64AndImm)),
        I64Or => (Some(I64OrImm), Some(I64OrImm)),
        I64Xor => (Some(I64XorImm), Some(I64XorImm)),
        I64Shl => (Some(I64ShlImm), None),
        I64ShrS => (Some(I64ShrSImm), None),
        I64ShrU => (Some(I64ShrUImm), None),
        I32Eq => (Some(I32EqImm), Some(I32EqImm)),
        I32Ne => (Some(I32NeImm), Some(I32NeImm)),
        I32LtS => (Some(I32LtSImm), Some(I32GtSImm)),
        I32LtU => (Some(I32LtUImm), Some(I32GtUImm)),
        I32LeS => (Some(I32LeSImm), Some(I32GeSImm)),
        I32LeU => (Some(I32LeUImm), Some(I32GeUImm)),
        I64Eq => (Some(I64EqImm), Some(I64EqImm)),
        I64Ne => (Some(I64NeImm), Some(I64NeImm)),
        I64LtS => (Some(I64LtSImm), Some(I64GtSImm)),
        I64LtU => (Some(I64LtUImm), Some(I64GtUImm)),
        I64LeS => (Some(I64LeSImm), Some(I64GeSImm)),
        I64LeU => (Some(I64LeUImm), Some(I64GeUImm)),
        _ => (None, None),
    }
}

/// A constant that fits an operation, which extends its sign.
fn small(operand: Operand) -> Option<u16> {
    let Place::Constant(value) = operand.place else { return None };
    let value = match operand.ty {
        ValType::I32 => i64::from(value as i32),
        ValType::I64 => value as i64,
        _ => return None,
    };
    i16::try_from(value).ok().map(|value| value as u16)
}

impl Compiler<'_> {
    pub fn numeric(&mut self, opcode: u32) -> Result<()> {
        match opcode {
            0x45 | 0x50 => {
                let value = self.pop_expect(if opcode == 0x45 { ValType::I32 } else { ValType::I64 })?;
                self.is_zero(value, opcode == 0x50);
            }
            0x46..=0x4f | 0x51..=0x5a => self.comparison(opcode)?,
            0xbc..=0xbf => {
                // The bits stay as they are.
                let (from, to) = match opcode {
                    0xbc => (ValType::F32, ValType::I32),
                    0xbd => (ValType::F64, ValType::I64),
                    0xbe => (ValType::I32, ValType::F32),
                    _ => (ValType::I64, ValType::F64),
                };
                let value = self.pop_expect(from)?;
                self.push_again(value, to);
            }
            _ => {
                if let Some((code, operand, result)) = binary(opcode) {
                    let (b, a) = (self.pop_expect(operand)?, self.pop_expect(operand)?);
                    self.binary(code, a, b, result);
                } else if let Some((code, operand, result)) = unary(opcode) {
                    let value = self.pop_slot(operand)?;
                    let dst = self.push(result);
                    self.emit_value(Op::new(code, dst, value, 0));
                } else {
                    return self.fail(format!("illegal opcode 0x{opcode:x}"));
                }
            }
        }
        Ok(())
    }

    fn comparison(&mut self, opcode: u32) -> Result<()> {
        use Code::*;
        let (ty, index, codes) = if opcode < 0x50 {
            (ValType::I32, opcode - 0x46, [I32Eq, I32Ne, I32LtS, I32LtU, I32LeS, I32LeU])
        } else {
            (ValType::I64, opcode - 0x51, [I64Eq, I64Ne, I64LtS, I64LtU, I64LeS, I64LeU])
        };
        let (b, a) = (self.pop_expect(ty)?, self.pop_expect(ty)?);
        // Greater is less the other way around.
        let (code, a, b) = match index {
            0..=3 => (codes[index as usize], a, b),
            4 | 5 => (codes[index as usize - 2], b, a),
            6 | 7 => (codes[index as usize - 2], a, b),
            _ => (codes[index as usize - 4], b, a),
        };
        self.binary(code, a, b, ValType::I32);
        Ok(())
    }

    fn binary(&mut self, code: Code, a: Operand, b: Operand, result: ValType) {
        let (right, left) = with_constant(code);
        let negated = |operand: Operand| {
            // Subtracting is adding the opposite.
            let Place::Constant(value) = operand.place else { return None };
            let negative = match operand.ty {
                ValType::I32 => u64::from((value as u32).wrapping_neg()),
                _ => value.wrapping_neg(),
            };
            small(Operand { place: Place::Constant(negative), ..operand })
        };
        let twin = match code {
            Code::I32Sub => negated(b).map(|n| (Code::I32AddImm, a, n)),
            Code::I64Sub => negated(b).map(|n| (Code::I64AddImm, a, n)),
            _ => match (right.zip(small(b)), left.zip(small(a))) {
                (Some((code, n)), _) => Some((code, a, n)),
                (None, Some((code, n))) => Some((code, b, n)),
                _ => None,
            },
        };
        if let Some((code, operand, number)) = twin {
            let value = self.read(operand);
            let dst = self.push(result);
            self.emit_value(Op::new(code, dst, value, number));
            return;
        }
        if self.fuse_sum(code, a, b, result) || self.fuse_sum(code, b, a, result) {
            return;
        }
        let (a, b) = (self.read(a), self.read(b));
        let dst = self.push(result);
        self.emit_value(Op::new(code, dst, a, b));
    }

    /// Makes one operation of a sum and the one before, if that made `part`
    /// by shifting or multiplying.
    fn fuse_sum(&mut self, code: Code, part: Operand, other: Operand, result: ValType) -> bool {
        let Some(last) = self.last.filter(|last| last + 1 == self.code.len()) else { return false };
        let op = self.code[last];
        let other = match other.place {
            Place::Home => other.home,
            Place::Local(slot) => slot,
            Place::Constant(_) => return false,
        };
        if part.place != Place::Home || op.a != part.home || other == part.home {
            return false;
        }
        let code = match (code, op.code, op.c) {
            (Code::I32Add, Code::I32ShlImm, 1) => Code::I32AddShl1,
            (Code::I32Add, Code::I32ShlImm, 2) => Code::I32AddShl2,
            (Code::I32Add, Code::I32ShlImm, 3) => Code::I32AddShl3,
            (Code::F32Add, Code::F32Mul, _) => Code::F32MulAdd,
            (Code::F64Add, Code::F64Mul, _) => Code::F64MulAdd,
            _ => return false,
        };
        self.code.pop();
        let dst = self.push(result);
        if matches!(code, Code::F32MulAdd | Code::F64MulAdd) {
            self.emit_value(Op::new(code, dst, op.b, op.c));
            self.extra(Op::new(Code::Extra, other, 0, 0));
        } else {
            self.emit_value(Op::new(code, dst, other, op.b));
        }
        true
    }

    /// Adds whether a value is zero, or null.
    pub fn is_zero(&mut self, value: Operand, is_wide: bool) {
        if !is_wide
            && value.place == Place::Home
            && let Some(last) = self.last
            && self.code[last].a == value.home
            && branch_on(self.code[last].code).is_some()
        {
            // The opposite of a comparison.
            self.code[last] = inverse(self.code[last]);
            self.push(ValType::I32);
            return;
        }
        let value = self.read(value);
        let dst = self.push(ValType::I32);
        self.emit_value(Op::new(if is_wide { Code::I64EqImm } else { Code::I32EqImm }, dst, value, 0));
    }

    /// Adds whether two references are the same.
    pub fn compare_equal(&mut self, a: Operand, b: Operand) {
        let (a, b) = (self.read(a), self.read(b));
        let dst = self.push(ValType::I32);
        self.emit_value(Op::new(Code::I64Eq, dst, a, b));
    }

    /// `i64.add128` and its relatives, which make two values.
    pub fn wide_arithmetic(&mut self, opcode: u32) -> Result<()> {
        let count = if opcode < 21 { 4 } else { 2 };
        let window = self.pop_window(&[ValType::I64; 4][..count])?;
        self.push_all(&[ValType::I64; 2]);
        let code = match opcode {
            19 => Code::Add128,
            20 => Code::Sub128,
            21 => Code::MulWideS,
            _ => Code::MulWideU,
        };
        self.emit(code, window, 0, 0);
        Ok(())
    }
}
