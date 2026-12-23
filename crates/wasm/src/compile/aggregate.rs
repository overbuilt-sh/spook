//! Structures, arrays and casts.

use super::*;
use crate::types::{Field, Storage};

const I32: ValType = ValType::I32;

/// A heap type in an extra word: the number of a definition, or in `a` which of
/// the abstract ones it is.
pub fn encode_heap(heap: Heap) -> Op {
    let kind = match heap {
        Heap::Type(id) => return Op::extra(u64::from(id.0) << 16),
        Heap::Func => 1,
        Heap::NoFunc => 2,
        Heap::Extern => 3,
        Heap::NoExtern => 4,
        Heap::Any => 5,
        Heap::Eq => 6,
        Heap::I31 => 7,
        Heap::Struct => 8,
        Heap::Array => 9,
        Heap::None => 10,
        Heap::Exn => 11,
        Heap::NoExn | Heap::Bottom => 12,
    };
    Op::new(Code::Extra, kind, 0, 0)
}

pub fn decode_heap(op: Op) -> Heap {
    match op.a {
        0 => Heap::Type(TypeId(op.number())),
        1 => Heap::Func,
        2 => Heap::NoFunc,
        3 => Heap::Extern,
        4 => Heap::NoExtern,
        5 => Heap::Any,
        6 => Heap::Eq,
        7 => Heap::I31,
        8 => Heap::Struct,
        9 => Heap::Array,
        10 => Heap::None,
        11 => Heap::Exn,
        _ => Heap::NoExn,
    }
}

fn nullable(id: TypeId) -> ValType {
    ValType::Ref(RefType { nullable: true, heap: Heap::Type(id) })
}

fn non_null(heap: Heap) -> ValType {
    ValType::Ref(RefType { nullable: false, heap })
}

impl<'a> Compiler<'a> {
    pub fn aggregate(&mut self) -> Result<()> {
        let opcode = self.reader.u32()?;
        match opcode {
            0..=5 => self.structure(opcode),
            6..=10 => self.new_array(opcode),
            11..=19 => self.array(opcode),
            20..=23 => {
                let to = RefType { nullable: opcode & 1 != 0, heap: self.heap()? };
                let value = self.pop_ref()?;
                self.check_cast(value.ty, to)?;
                let slot = self.read(value);
                if opcode < 22 {
                    let dst = self.push(I32);
                    self.emit_test(dst, slot, to);
                } else {
                    self.emit(Code::RefCast, slot, 0, u16::from(to.nullable));
                    self.extra(encode_heap(to.heap));
                    self.push_again(value, ValType::Ref(to));
                }
                Ok(())
            }
            24 | 25 => self.branch_on_cast(opcode == 24),
            26 | 27 => {
                let (from, to) =
                    if opcode == 26 { (Heap::Extern, Heap::Any) } else { (Heap::Any, Heap::Extern) };
                let value = self.pop_expect(ValType::Ref(RefType { nullable: true, heap: from }))?;
                let nullable = value.ty.as_ref().is_some_and(|ty| ty.nullable);
                self.push_again(value, ValType::Ref(RefType { nullable, heap: to }));
                Ok(())
            }
            28 => {
                let value = self.pop_slot(I32)?;
                let dst = self.push(non_null(Heap::I31));
                self.emit_value(Op::new(Code::RefI31, dst, value, 0));
                Ok(())
            }
            29 | 30 => {
                let value = self.pop_slot(ValType::Ref(RefType { nullable: true, heap: Heap::I31 }))?;
                let dst = self.push(I32);
                let code = if opcode == 29 { Code::I31GetS } else { Code::I31GetU };
                self.emit_value(Op::new(code, dst, value, 0));
                Ok(())
            }
            _ => self.fail(format!("illegal opcode 0xfb {opcode:x}")),
        }
    }

    /// Whether `slot` has a reference of a type.
    pub fn emit_test(&mut self, dst: u16, slot: u16, ty: RefType) {
        self.emit_value(Op::new(Code::RefTest, dst, slot, u16::from(ty.nullable)));
        self.extra(encode_heap(ty.heap));
    }

    /// Only casts within one hierarchy are valid.
    fn check_cast(&self, from: ValType, to: RefType) -> Result<()> {
        let types = &self.module.types;
        let mut top = Heap::Any;
        for heap in [Heap::Func, Heap::Extern, Heap::Exn] {
            if types.heap_matches(to.heap, heap) {
                top = heap;
            }
        }
        self.check(from, ValType::Ref(RefType { nullable: true, heap: top }))
    }

    // Structures.

    fn fields(&self, id: TypeId) -> Result<&'a [Field]> {
        match self.module.types.fields(id) {
            Some(fields) => Ok(fields),
            None => self.fail("type mismatch: not a struct type"),
        }
    }

    fn structure(&mut self, opcode: u32) -> Result<()> {
        let id = self.type_id()?;
        let fields = self.fields(id)?;
        if opcode < 2 {
            let code = if opcode == 0 { Code::StructNew } else { Code::StructNewDefault };
            let mut window = 0;
            let types: Vec<_> = fields.iter().map(|field| field.storage.unpacked()).collect();
            if opcode == 0 {
                window = self.pop_window(&types)?;
            } else if !types.iter().all(|ty| ty.has_default()) {
                return self.fail("type mismatch: a field has no default value");
            }
            let dst = self.push(non_null(Heap::Type(id)));
            self.emit_value(Op::new(code, dst, window, crate::types::slots(&types) as u16));
            self.extra(Op::extra(u64::from(id.0)));
            return Ok(());
        }
        let index = self.reader.u32()? as usize;
        let Some(field) = fields.get(index).copied() else {
            return self.fail(format!("unknown field {index}"));
        };
        let slot = fields[..index].iter().map(|f| f.storage.unpacked().slots() as u16).sum();
        let ty = field.storage.unpacked();
        if opcode == 5 {
            if !field.mutable {
                return self.fail("field is immutable");
            }
            let value = self.pop_slot(ty)?;
            let object = self.pop_slot(nullable(id))?;
            let code = match field.storage {
                Storage::Value(ValType::V128) => Code::StructSet128,
                _ => Code::StructSet,
            };
            self.emit(code, object, value, slot);
            return Ok(());
        }
        if field.storage.is_packed() == (opcode == 2) {
            return self.fail("type mismatch: only packed fields are read with a sign");
        }
        let object = self.pop_slot(nullable(id))?;
        let dst = self.push(ty);
        let code = match field.storage {
            Storage::I8 if opcode == 3 => Code::StructGet8S,
            Storage::I8 => Code::StructGet8U,
            Storage::I16 if opcode == 3 => Code::StructGet16S,
            Storage::I16 => Code::StructGet16U,
            Storage::Value(ValType::V128) => Code::StructGet128,
            _ => Code::StructGet,
        };
        self.emit_value(Op::new(code, dst, object, slot));
        Ok(())
    }

    // Arrays.

    fn element(&self, id: TypeId) -> Result<Field> {
        match self.module.types.array(id) {
            Some(field) => Ok(field),
            None => self.fail("type mismatch: not an array type"),
        }
    }

    /// The segment that an array gets its elements from.
    fn segment(&mut self, field: Field, has_data: bool) -> Result<u32> {
        if has_data {
            if field.storage.unpacked().is_ref() {
                return self.fail("array type is not numeric or vector");
            }
            return self.data_segment();
        }
        let (index, ty) = self.element_segment()?;
        self.check(ty, field.storage.unpacked())?;
        if field.storage.is_packed() {
            return self.fail("type mismatch: the array is not one of references");
        }
        Ok(index)
    }

    fn new_array(&mut self, opcode: u32) -> Result<()> {
        let id = self.type_id()?;
        let field = self.element(id)?;
        let ty = field.storage.unpacked();
        let mut extra = None;
        let (code, b, c) = match opcode {
            6 => {
                let (count, value) = (self.pop_slot(I32)?, self.pop_slot(ty)?);
                (Code::ArrayNew, value, count)
            }
            7 => {
                if !ty.has_default() {
                    return self.fail("type mismatch: the element type has no default value");
                }
                (Code::ArrayNewDefault, self.pop_slot(I32)?, 0)
            }
            8 => {
                let count = self.reader.u32()?;
                if count > limits::ARRAY_OPERANDS {
                    return self.fail("too many operands for array.new_fixed");
                }
                let window = self.pop_window(&vec![ty; count as usize])?;
                (Code::ArrayNewFixed, window, count as u16)
            }
            _ => {
                let segment = self.segment(field, opcode == 9)?;
                extra = Some(segment);
                let (count, offset) = (self.pop_slot(I32)?, self.pop_slot(I32)?);
                (if opcode == 9 { Code::ArrayNewData } else { Code::ArrayNewElem }, offset, count)
            }
        };
        let dst = self.push(non_null(Heap::Type(id)));
        self.emit_value(Op::new(code, dst, b, c));
        self.extra(Op::extra(u64::from(id.0)));
        if let Some(segment) = extra {
            self.extra(Op::extra(u64::from(segment)));
        }
        Ok(())
    }

    fn array(&mut self, opcode: u32) -> Result<()> {
        if opcode == 15 {
            let array = self.pop_slot(ValType::Ref(RefType { nullable: true, heap: Heap::Array }))?;
            let dst = self.push(I32);
            self.emit_value(Op::new(Code::ArrayLen, dst, array, 0));
            return Ok(());
        }
        let id = self.type_id()?;
        let field = self.element(id)?;
        let ty = field.storage.unpacked();
        let size = field.storage.size() as u16;
        if opcode < 14 {
            if field.storage.is_packed() == (opcode == 11) {
                return self.fail("type mismatch: only packed elements are read with a sign");
            }
            let (index, array) = (self.pop_slot(I32)?, self.pop_slot(nullable(id))?);
            let dst = self.push(ty);
            let code = if opcode == 12 { Code::ArrayGetS } else { Code::ArrayGet };
            self.emit_value(Op::new(code, dst, array, index));
            self.extra(Op::new(Code::Extra, size, 0, 0));
            return Ok(());
        }
        if !field.mutable {
            return self.fail("array is immutable");
        }
        match opcode {
            14 => {
                let value = self.pop_slot(ty)?;
                let (index, array) = (self.pop_slot(I32)?, self.pop_slot(nullable(id))?);
                self.emit(Code::ArraySet, array, index, value);
                self.extra(Op::new(Code::Extra, size, 0, 0));
            }
            16 => {
                let (count, value) = (self.pop_slot(I32)?, self.pop_slot(ty)?);
                let (index, array) = (self.pop_slot(I32)?, self.pop_slot(nullable(id))?);
                self.emit(Code::ArrayFill, array, index, value);
                self.extra(Op::new(Code::Extra, size, count, 0));
            }
            17 => {
                let from = self.type_id()?;
                let from_field = self.element(from)?;
                if !self.module.types.may_copy(from_field.storage, field.storage) {
                    return self.fail("array types do not match");
                }
                let (count, from_index) = (self.pop_slot(I32)?, self.pop_slot(I32)?);
                let from = self.pop_slot(nullable(from))?;
                let (index, array) = (self.pop_slot(I32)?, self.pop_slot(nullable(id))?);
                self.emit(Code::ArrayCopy, array, index, from);
                self.extra(Op::new(Code::Extra, size, count, from_index));
            }
            _ => {
                let segment = self.segment(field, opcode == 18)?;
                let (count, offset) = (self.pop_slot(I32)?, self.pop_slot(I32)?);
                let (index, array) = (self.pop_slot(I32)?, self.pop_slot(nullable(id))?);
                let code = if opcode == 18 { Code::ArrayInitData } else { Code::ArrayInitElem };
                self.emit(code, array, index, offset);
                self.extra(Op::new(Code::Extra, size, count, 0));
                self.extra(Op::extra(u64::from(segment)));
            }
        }
        Ok(())
    }
}
