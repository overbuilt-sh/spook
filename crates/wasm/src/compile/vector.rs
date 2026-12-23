//! Instructions on vectors.

use super::*;

const I32: ValType = ValType::I32;
const V128: ValType = ValType::V128;

/// The type of the numbers in a vector and how many there are, for the
/// instructions that splat, extract and replace them.
fn lanes(opcode: u32) -> (ValType, u8) {
    match opcode {
        15 | 21..=23 => (I32, 16),
        16 | 24..=26 => (I32, 8),
        17 | 27 | 28 => (I32, 4),
        18 | 29 | 30 => (ValType::I64, 2),
        19 | 31 | 32 => (ValType::F32, 4),
        _ => (ValType::F64, 2),
    }
}

/// How many bytes an instruction loads or stores.
fn size(opcode: u32) -> u32 {
    match opcode {
        0 | 11 => 16,
        7 | 84 | 88 => 1,
        8 | 85 | 89 => 2,
        9 | 86 | 90 | 92 => 4,
        _ => 8,
    }
}

impl Compiler<'_> {
    pub fn vector(&mut self) -> Result<()> {
        let opcode = self.reader.u32()?;
        match opcode {
            0..=11 | 84..=93 => self.vector_memory(opcode)?,
            12 => {
                let value = u128::from_le_bytes(self.reader.array()?);
                let dst = self.push(V128);
                self.emit_value(Op::new(Code::Const128, dst, 0, 0));
                self.bytes(value);
            }
            13 => {
                let lanes: [u8; 16] = self.reader.array()?;
                if lanes.iter().any(|lane| *lane >= 32) {
                    return self.fail("invalid lane index");
                }
                let (b, a) = (self.pop_slot(V128)?, self.pop_slot(V128)?);
                let dst = self.push(V128);
                self.emit_value(Op::new(Code::VectorShuffle, dst, a, b));
                self.bytes(u128::from_le_bytes(lanes));
            }
            15..=20 => {
                let value = self.pop_slot(lanes(opcode).0)?;
                self.vector_value(Code::VectorSplat, V128, opcode, [value, 0, 0]);
            }
            21..=34 => {
                let (ty, count) = lanes(opcode);
                let lane = self.lane(count)?;
                if matches!(opcode, 23 | 26 | 28 | 30 | 32 | 34) {
                    let (value, vector) = (self.pop_slot(ty)?, self.pop_slot(V128)?);
                    self.vector_value(Code::VectorReplace, V128, opcode, [vector, value, lane]);
                } else {
                    let vector = self.pop_slot(V128)?;
                    self.vector_value(Code::VectorExtract, ty, opcode, [vector, 0, lane]);
                }
            }
            83 | 99 | 100 | 131 | 132 | 163 | 164 | 195 | 196 => {
                let vector = self.pop_slot(V128)?;
                self.vector_value(Code::VectorExtract, I32, opcode, [vector, 0, 0]);
            }
            107..=109 | 139..=141 | 171..=173 | 203..=205 => {
                let (count, vector) = (self.pop_slot(I32)?, self.pop_slot(V128)?);
                self.vector_value(Code::VectorShift, V128, opcode, [vector, count, 0]);
            }
            77
            | 94..=98
            | 103..=106
            | 116
            | 117
            | 122
            | 124..=129
            | 135..=138
            | 148
            | 160
            | 161
            | 167..=170
            | 192
            | 193
            | 199..=202
            | 224
            | 225
            | 227
            | 236
            | 237
            | 239
            | 248..=255
            | 257..=260 => {
                let vector = self.pop_slot(V128)?;
                self.vector_value(Code::VectorUnary, V128, opcode, [vector, 0, 0]);
            }
            82 | 261..=268 | 275 => {
                let c = self.pop_slot(V128)?;
                let (b, a) = (self.pop_slot(V128)?, self.pop_slot(V128)?);
                self.vector_value(Code::VectorTernary, V128, opcode, [a, b, c]);
            }
            14
            | 35..=76
            | 78..=81
            | 101
            | 102
            | 110..=115
            | 118..=121
            | 123
            | 130
            | 133
            | 134
            | 142..=147
            | 149..=153
            | 155..=159
            | 174
            | 177
            | 181..=186
            | 188..=191
            | 206
            | 209
            | 213..=223
            | 228..=235
            | 240..=247
            | 256
            | 269..=274 => {
                let (b, a) = (self.pop_slot(V128)?, self.pop_slot(V128)?);
                self.vector_value(Code::VectorBinary, V128, opcode, [a, b, 0]);
            }
            _ => return self.fail(format!("illegal opcode 0xfd {opcode:x}")),
        }
        Ok(())
    }

    fn lane(&mut self, count: u8) -> Result<u16> {
        let lane = self.reader.byte()?;
        if lane >= count { self.fail("invalid lane index") } else { Ok(u16::from(lane)) }
    }

    /// Adds an operation with its third operand or lane last.
    fn vector_value(&mut self, code: Code, result: ValType, opcode: u32, operands: [u16; 3]) {
        let dst = self.push(result);
        self.emit_value(Op::new(code, dst, operands[0], operands[1]));
        self.extra(Op::new(Code::Extra, opcode as u16, operands[2], 0));
    }

    /// Adds 16 bytes to the last operation.
    fn bytes(&mut self, value: u128) {
        for part in 0..3 {
            self.extra(Op::extra((value >> (48 * part)) as u64));
        }
    }

    fn vector_memory(&mut self, opcode: u32) -> Result<()> {
        let size = size(opcode);
        let place = self.memory_place(size, false)?;
        let (load, store) = (Code::Load128, Code::Store128);
        match opcode {
            0 => return self.access(load, Code::Load128Far, V128, place, false),
            11 => return self.access(store, Code::Store128Far, V128, place, true),
            _ => {}
        }
        let (mut lane, mut vector) = (0, 0);
        let has_lane = (84..=91).contains(&opcode);
        if has_lane {
            lane = self.lane((16 / size) as u8)?;
            vector = self.pop_slot(V128)?;
        }
        let address = self.pop_slot(place.address)?;
        self.choose_memory(place.memory);
        if opcode >= 88 && has_lane {
            self.emit(Code::VectorMemory, 0, address, vector);
        } else {
            let dst = self.push(V128);
            self.emit_value(Op::new(Code::VectorMemory, dst, address, vector));
        }
        self.extra(Op::new(Code::Extra, opcode as u16, lane, 0));
        self.extra(Op::extra(place.offset));
        Ok(())
    }
}
