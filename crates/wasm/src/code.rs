//! The internal code that functions are compiled to.
//!
//! An operation names the slots of its function's frame that it reads and
//! writes, so most of what WebAssembly does with its stack costs nothing. All
//! operations have the same size and shape: `a` is where the result goes, `b`
//! and `c` are where operands come from. What does not fit is in words of the
//! kind [`Code::Extra`] that follow.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Op {
    pub code: Code,
    pub a: u16,
    pub b: u16,
    pub c: u16,
}

impl Op {
    pub fn new(code: Code, a: u16, b: u16, c: u16) -> Self {
        Self { code, a, b, c }
    }

    /// An operation with a 32-bit number in the place of `b` and `c`.
    pub fn wide(code: Code, a: u16, number: u32) -> Self {
        Self { code, a, b: number as u16, c: (number >> 16) as u16 }
    }

    /// The number in the place of `b` and `c`.
    #[inline(always)]
    pub fn number(self) -> u32 {
        u32::from(self.b) | u32::from(self.c) << 16
    }

    /// All 48 bits of an extra word.
    #[inline(always)]
    pub fn bits(self) -> u64 {
        u64::from(self.a) | u64::from(self.number()) << 16
    }

    pub fn extra(bits: u64) -> Self {
        Self::wide(Code::Extra, bits as u16, (bits >> 16) as u32)
    }
}

/// Calls a macro with all numeric operations: opcode, name, operands and what
/// they do. Comparisons have a second name, for branching on them.
macro_rules! numeric_ops {
    ($go:ident) => {
        $go! {
            unary {
                0x67 I32Clz (a: u32) -> u32 { a.leading_zeros() }
                0x68 I32Ctz (a: u32) -> u32 { a.trailing_zeros() }
                0x69 I32Popcnt (a: u32) -> u32 { a.count_ones() }
                0x79 I64Clz (a: u64) -> u64 { u64::from(a.leading_zeros()) }
                0x7a I64Ctz (a: u64) -> u64 { u64::from(a.trailing_zeros()) }
                0x7b I64Popcnt (a: u64) -> u64 { u64::from(a.count_ones()) }
                0x8b F32Abs (a: f32) -> f32 { a.abs() }
                0x8c F32Neg (a: f32) -> f32 { -a }
                0x8d F32Ceil (a: f32) -> f32 { quiet32(a).ceil() }
                0x8e F32Floor (a: f32) -> f32 { quiet32(a).floor() }
                0x8f F32Trunc (a: f32) -> f32 { quiet32(a).trunc() }
                0x90 F32Nearest (a: f32) -> f32 { quiet32(a).round_ties_even() }
                0x91 F32Sqrt (a: f32) -> f32 { a.sqrt() }
                0x99 F64Abs (a: f64) -> f64 { a.abs() }
                0x9a F64Neg (a: f64) -> f64 { -a }
                0x9b F64Ceil (a: f64) -> f64 { quiet64(a).ceil() }
                0x9c F64Floor (a: f64) -> f64 { quiet64(a).floor() }
                0x9d F64Trunc (a: f64) -> f64 { quiet64(a).trunc() }
                0x9e F64Nearest (a: f64) -> f64 { quiet64(a).round_ties_even() }
                0x9f F64Sqrt (a: f64) -> f64 { a.sqrt() }
                0xa7 I32WrapI64 (a: u64) -> u32 { a as u32 }
                0xa8 I32TruncF32S (a: f32) -> i32 { trunc_i32(f64::from(a))? }
                0xa9 I32TruncF32U (a: f32) -> u32 { trunc_u32(f64::from(a))? }
                0xaa I32TruncF64S (a: f64) -> i32 { trunc_i32(a)? }
                0xab I32TruncF64U (a: f64) -> u32 { trunc_u32(a)? }
                0xac I64ExtendI32S (a: i32) -> i64 { i64::from(a) }
                0xad I64ExtendI32U (a: u32) -> u64 { u64::from(a) }
                0xae I64TruncF32S (a: f32) -> i64 { trunc_i64(f64::from(a))? }
                0xaf I64TruncF32U (a: f32) -> u64 { trunc_u64(f64::from(a))? }
                0xb0 I64TruncF64S (a: f64) -> i64 { trunc_i64(a)? }
                0xb1 I64TruncF64U (a: f64) -> u64 { trunc_u64(a)? }
                0xb2 F32ConvertI32S (a: i32) -> f32 { a as f32 }
                0xb3 F32ConvertI32U (a: u32) -> f32 { a as f32 }
                0xb4 F32ConvertI64S (a: i64) -> f32 { a as f32 }
                0xb5 F32ConvertI64U (a: u64) -> f32 { a as f32 }
                0xb6 F32DemoteF64 (a: f64) -> f32 { a as f32 }
                0xb7 F64ConvertI32S (a: i32) -> f64 { f64::from(a) }
                0xb8 F64ConvertI32U (a: u32) -> f64 { f64::from(a) }
                0xb9 F64ConvertI64S (a: i64) -> f64 { a as f64 }
                0xba F64ConvertI64U (a: u64) -> f64 { a as f64 }
                0xbb F64PromoteF32 (a: f32) -> f64 { f64::from(a) }
                0xc0 I32Extend8S (a: i32) -> i32 { i32::from(a as i8) }
                0xc1 I32Extend16S (a: i32) -> i32 { i32::from(a as i16) }
                0xc2 I64Extend8S (a: i64) -> i64 { i64::from(a as i8) }
                0xc3 I64Extend16S (a: i64) -> i64 { i64::from(a as i16) }
                0xc4 I64Extend32S (a: i64) -> i64 { i64::from(a as i32) }
                0xfc00 I32TruncSatF32S (a: f32) -> i32 { a as i32 }
                0xfc01 I32TruncSatF32U (a: f32) -> u32 { a as u32 }
                0xfc02 I32TruncSatF64S (a: f64) -> i32 { a as i32 }
                0xfc03 I32TruncSatF64U (a: f64) -> u32 { a as u32 }
                0xfc04 I64TruncSatF32S (a: f32) -> i64 { a as i64 }
                0xfc05 I64TruncSatF32U (a: f32) -> u64 { a as u64 }
                0xfc06 I64TruncSatF64S (a: f64) -> i64 { a as i64 }
                0xfc07 I64TruncSatF64U (a: f64) -> u64 { a as u64 }
            }
            binary {
                0x6a I32Add (a: u32, b: u32) -> u32 { a.wrapping_add(b) }
                0x6b I32Sub (a: u32, b: u32) -> u32 { a.wrapping_sub(b) }
                0x6c I32Mul (a: u32, b: u32) -> u32 { a.wrapping_mul(b) }
                0x6d I32DivS (a: i32, b: i32) -> i32 { a.checked_div(b).ok_or_else(|| divided(b == 0))? }
                0x6e I32DivU (a: u32, b: u32) -> u32 { a.checked_div(b).ok_or(Trap::DivideByZero)? }
                0x6f I32RemS (a: i32, b: i32) -> i32 { remainder(b != 0, || a.wrapping_rem(b))? }
                0x70 I32RemU (a: u32, b: u32) -> u32 { a.checked_rem(b).ok_or(Trap::DivideByZero)? }
                0x71 I32And (a: u32, b: u32) -> u32 { a & b }
                0x72 I32Or (a: u32, b: u32) -> u32 { a | b }
                0x73 I32Xor (a: u32, b: u32) -> u32 { a ^ b }
                0x74 I32Shl (a: u32, b: u32) -> u32 { a.wrapping_shl(b) }
                0x75 I32ShrS (a: i32, b: u32) -> i32 { a.wrapping_shr(b) }
                0x76 I32ShrU (a: u32, b: u32) -> u32 { a.wrapping_shr(b) }
                0x77 I32Rotl (a: u32, b: u32) -> u32 { a.rotate_left(b & 31) }
                0x78 I32Rotr (a: u32, b: u32) -> u32 { a.rotate_right(b & 31) }
                0x7c I64Add (a: u64, b: u64) -> u64 { a.wrapping_add(b) }
                0x7d I64Sub (a: u64, b: u64) -> u64 { a.wrapping_sub(b) }
                0x7e I64Mul (a: u64, b: u64) -> u64 { a.wrapping_mul(b) }
                0x7f I64DivS (a: i64, b: i64) -> i64 { a.checked_div(b).ok_or_else(|| divided(b == 0))? }
                0x80 I64DivU (a: u64, b: u64) -> u64 { a.checked_div(b).ok_or(Trap::DivideByZero)? }
                0x81 I64RemS (a: i64, b: i64) -> i64 { remainder(b != 0, || a.wrapping_rem(b))? }
                0x82 I64RemU (a: u64, b: u64) -> u64 { a.checked_rem(b).ok_or(Trap::DivideByZero)? }
                0x83 I64And (a: u64, b: u64) -> u64 { a & b }
                0x84 I64Or (a: u64, b: u64) -> u64 { a | b }
                0x85 I64Xor (a: u64, b: u64) -> u64 { a ^ b }
                0x86 I64Shl (a: u64, b: u64) -> u64 { a.wrapping_shl(b as u32) }
                0x87 I64ShrS (a: i64, b: u64) -> i64 { a.wrapping_shr(b as u32) }
                0x88 I64ShrU (a: u64, b: u64) -> u64 { a.wrapping_shr(b as u32) }
                0x89 I64Rotl (a: u64, b: u64) -> u64 { a.rotate_left(b as u32 & 63) }
                0x8a I64Rotr (a: u64, b: u64) -> u64 { a.rotate_right(b as u32 & 63) }
                0x5b F32Eq (a: f32, b: f32) -> bool { a == b }
                0x5c F32Ne (a: f32, b: f32) -> bool { a != b }
                0x5d F32Lt (a: f32, b: f32) -> bool { a < b }
                0x5e F32Gt (a: f32, b: f32) -> bool { a > b }
                0x5f F32Le (a: f32, b: f32) -> bool { a <= b }
                0x60 F32Ge (a: f32, b: f32) -> bool { a >= b }
                0x61 F64Eq (a: f64, b: f64) -> bool { a == b }
                0x62 F64Ne (a: f64, b: f64) -> bool { a != b }
                0x63 F64Lt (a: f64, b: f64) -> bool { a < b }
                0x64 F64Gt (a: f64, b: f64) -> bool { a > b }
                0x65 F64Le (a: f64, b: f64) -> bool { a <= b }
                0x66 F64Ge (a: f64, b: f64) -> bool { a >= b }
                0x92 F32Add (a: f32, b: f32) -> f32 { a + b }
                0x93 F32Sub (a: f32, b: f32) -> f32 { a - b }
                0x94 F32Mul (a: f32, b: f32) -> f32 { a * b }
                0x95 F32Div (a: f32, b: f32) -> f32 { a / b }
                0x96 F32Min (a: f32, b: f32) -> f32 { min32(a, b) }
                0x97 F32Max (a: f32, b: f32) -> f32 { max32(a, b) }
                0x98 F32Copysign (a: f32, b: f32) -> f32 { a.copysign(b) }
                0xa0 F64Add (a: f64, b: f64) -> f64 { a + b }
                0xa1 F64Sub (a: f64, b: f64) -> f64 { a - b }
                0xa2 F64Mul (a: f64, b: f64) -> f64 { a * b }
                0xa3 F64Div (a: f64, b: f64) -> f64 { a / b }
                0xa4 F64Min (a: f64, b: f64) -> f64 { min64(a, b) }
                0xa5 F64Max (a: f64, b: f64) -> f64 { max64(a, b) }
                0xa6 F64Copysign (a: f64, b: f64) -> f64 { a.copysign(b) }
            }
            immediate {
                I32AddImm (a: u32, b: u32) -> u32 { a.wrapping_add(b) }
                I32MulImm (a: u32, b: u32) -> u32 { a.wrapping_mul(b) }
                I32AndImm (a: u32, b: u32) -> u32 { a & b }
                I32OrImm (a: u32, b: u32) -> u32 { a | b }
                I32XorImm (a: u32, b: u32) -> u32 { a ^ b }
                I32ShlImm (a: u32, b: u32) -> u32 { a.wrapping_shl(b) }
                I32ShrSImm (a: i32, b: u32) -> i32 { a.wrapping_shr(b) }
                I32ShrUImm (a: u32, b: u32) -> u32 { a.wrapping_shr(b) }
                I64AddImm (a: u64, b: u64) -> u64 { a.wrapping_add(b) }
                I64MulImm (a: u64, b: u64) -> u64 { a.wrapping_mul(b) }
                I64AndImm (a: u64, b: u64) -> u64 { a & b }
                I64OrImm (a: u64, b: u64) -> u64 { a | b }
                I64XorImm (a: u64, b: u64) -> u64 { a ^ b }
                I64ShlImm (a: u64, b: u64) -> u64 { a.wrapping_shl(b as u32) }
                I64ShrSImm (a: i64, b: u64) -> i64 { a.wrapping_shr(b as u32) }
                I64ShrUImm (a: u64, b: u64) -> u64 { a.wrapping_shr(b as u32) }
            }
            compare {
                I32Eq BrI32Eq (a: u32, b: u32) { a == b }
                I32Ne BrI32Ne (a: u32, b: u32) { a != b }
                I32LtS BrI32LtS (a: i32, b: i32) { a < b }
                I32LtU BrI32LtU (a: u32, b: u32) { a < b }
                I32LeS BrI32LeS (a: i32, b: i32) { a <= b }
                I32LeU BrI32LeU (a: u32, b: u32) { a <= b }
                I64Eq BrI64Eq (a: u64, b: u64) { a == b }
                I64Ne BrI64Ne (a: u64, b: u64) { a != b }
                I64LtS BrI64LtS (a: i64, b: i64) { a < b }
                I64LtU BrI64LtU (a: u64, b: u64) { a < b }
                I64LeS BrI64LeS (a: i64, b: i64) { a <= b }
                I64LeU BrI64LeU (a: u64, b: u64) { a <= b }
            }
            compare_immediate {
                I32EqImm BrI32EqImm (a: u32, b: u32) { a == b }
                I32NeImm BrI32NeImm (a: u32, b: u32) { a != b }
                I32LtSImm BrI32LtSImm (a: i32, b: i32) { a < b }
                I32LtUImm BrI32LtUImm (a: u32, b: u32) { a < b }
                I32GtSImm BrI32GtSImm (a: i32, b: i32) { a > b }
                I32GtUImm BrI32GtUImm (a: u32, b: u32) { a > b }
                I32LeSImm BrI32LeSImm (a: i32, b: i32) { a <= b }
                I32LeUImm BrI32LeUImm (a: u32, b: u32) { a <= b }
                I32GeSImm BrI32GeSImm (a: i32, b: i32) { a >= b }
                I32GeUImm BrI32GeUImm (a: u32, b: u32) { a >= b }
                I64EqImm BrI64EqImm (a: u64, b: u64) { a == b }
                I64NeImm BrI64NeImm (a: u64, b: u64) { a != b }
                I64LtSImm BrI64LtSImm (a: i64, b: i64) { a < b }
                I64LtUImm BrI64LtUImm (a: u64, b: u64) { a < b }
                I64GtSImm BrI64GtSImm (a: i64, b: i64) { a > b }
                I64GtUImm BrI64GtUImm (a: u64, b: u64) { a > b }
                I64LeSImm BrI64LeSImm (a: i64, b: i64) { a <= b }
                I64LeUImm BrI64LeUImm (a: u64, b: u64) { a <= b }
                I64GeSImm BrI64GeSImm (a: i64, b: i64) { a >= b }
                I64GeUImm BrI64GeUImm (a: u64, b: u64) { a >= b }
            }
            load {
                0x28 I32Load I32LoadFar I32 (x: [u8; 4]) { u64::from(u32::from_le_bytes(x)) }
                0x29 I64Load I64LoadFar I64 (x: [u8; 8]) { u64::from_le_bytes(x) }
                0x2a F32Load F32LoadFar F32 (x: [u8; 4]) { u64::from(u32::from_le_bytes(x)) }
                0x2b F64Load F64LoadFar F64 (x: [u8; 8]) { u64::from_le_bytes(x) }
                0x2c I32Load8S I32Load8SFar I32 (x: [u8; 1]) { u64::from(i32::from(x[0] as i8) as u32) }
                0x2d I32Load8U I32Load8UFar I32 (x: [u8; 1]) { u64::from(x[0]) }
                0x2e I32Load16S I32Load16SFar I32 (x: [u8; 2]) { u64::from(i32::from(i16::from_le_bytes(x)) as u32) }
                0x2f I32Load16U I32Load16UFar I32 (x: [u8; 2]) { u64::from(u16::from_le_bytes(x)) }
                0x30 I64Load8S I64Load8SFar I64 (x: [u8; 1]) { i64::from(x[0] as i8) as u64 }
                0x31 I64Load8U I64Load8UFar I64 (x: [u8; 1]) { u64::from(x[0]) }
                0x32 I64Load16S I64Load16SFar I64 (x: [u8; 2]) { i64::from(i16::from_le_bytes(x)) as u64 }
                0x33 I64Load16U I64Load16UFar I64 (x: [u8; 2]) { u64::from(u16::from_le_bytes(x)) }
                0x34 I64Load32S I64Load32SFar I64 (x: [u8; 4]) { i64::from(i32::from_le_bytes(x)) as u64 }
                0x35 I64Load32U I64Load32UFar I64 (x: [u8; 4]) { u64::from(u32::from_le_bytes(x)) }
            }
            store {
                0x36 I32Store I32StoreFar I32 4
                0x37 I64Store I64StoreFar I64 8
                0x38 F32Store F32StoreFar F32 4
                0x39 F64Store F64StoreFar F64 8
                0x3a I32Store8 I32Store8Far I32 1
                0x3b I32Store16 I32Store16Far I32 2
                0x3c I64Store8 I64Store8Far I64 1
                0x3d I64Store16 I64Store16Far I64 2
                0x3e I64Store32 I64Store32Far I64 4
            }
        }
    };
}
pub(crate) use numeric_ops;

macro_rules! define_code {
    (
        unary { $($o1:literal $unary:ident ($($p1:tt)*) -> $r1:ident $b1:block)* }
        binary { $($o2:literal $binary:ident ($($p2:tt)*) -> $r2:ident $b2:block)* }
        immediate { $($immediate:ident ($($p3:tt)*) -> $r3:ident $b3:block)* }
        compare { $($compare:ident $branch:ident ($($p4:tt)*) $b4:block)* }
        compare_immediate { $($compare_i:ident $branch_i:ident ($($p5:tt)*) $b5:block)* }
        load { $($o6:literal $load:ident $load_far:ident $t6:ident ($($p6:tt)*) $b6:block)* }
        store { $($o7:literal $store:ident $store_far:ident $t7:ident $n7:literal)* }
    ) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        #[repr(u16)]
        pub enum Code {
            $($unary,)* $($binary,)* $($immediate,)*
            $($compare, $branch,)* $($compare_i, $branch_i,)*
            $($load, $load_far,)* $($store, $store_far,)*

            /// More of the operation before it.
            Extra,
            Unreachable,

            // What often comes together. Adds `b` and `c`, shifted.
            I32AddShl1,
            I32AddShl2,
            I32AddShl3,
            /// Adds `a` of an extra word to the product of `b` and `c`, rounding twice.
            F32MulAdd,
            F64MulAdd,

            // Moving values.
            Copy,
            Copy128,
            /// Copies `c` slots from `b` on to `a` on.
            CopyRange,
            /// A number of 32 bits.
            Const,
            /// The upper 32 bits are in an extra word.
            Const64,
            Const128,
            /// The condition is `a` of an extra word.
            Select,
            Select128,
            GlobalGet,
            GlobalSet,
            GlobalGet128,
            GlobalSet128,

            // Control. Distances are from the operation after.
            Br,
            /// Branches if `a` is not zero.
            BrIf,
            BrIfZero,
            /// Continues with one of the `number + 1` branches that follow.
            BrTable,
            Return,
            /// Returns the slot `a`.
            ReturnValue,
            /// Calls a function defined in the module, whose arguments are in the slots from `a` on.
            Call,
            CallImport,
            /// Calls the function that `b` refers to.
            CallRef,
            /// The index is in `b`. An extra word has the type, another the table.
            CallIndirect,
            ReturnCall,
            ReturnCallRef,
            ReturnCallIndirect,
            Throw,
            ThrowRef,

            // References.
            /// Traps if `a` is null.
            NonNull,
            RefFunc,
            /// Whether `b` matches a type, described by an extra word, or is null if `c` says so.
            RefTest,
            /// Traps if `a` does not match.
            RefCast,
            RefI31,
            I31GetS,
            I31GetU,

            // Memory of any kind. An extra word says which.
            MemorySize,
            MemoryGrow,
            MemoryFill,
            MemoryCopy,
            MemoryInit,
            DataDrop,
            /// The operation that follows is for the memory `a`, not the first.
            InMemory,

            // Tables. An extra word says which.
            TableGet,
            TableSet,
            TableSize,
            TableGrow,
            TableFill,
            TableCopy,
            TableInit,
            ElemDrop,

            // Vectors. An extra word has the opcode in `a`, and a third operand
            // or a lane in `b`.
            VectorUnary,
            VectorBinary,
            VectorTernary,
            /// By the number in `c`.
            VectorShift,
            /// Makes a vector of a number.
            VectorSplat,
            /// Makes a number of a vector.
            VectorExtract,
            VectorReplace,
            /// The lanes are in extra words.
            VectorShuffle,
            /// Loads or stores `a`, or changes a lane of `c`.
            VectorMemory,
            Load128,
            Load128Far,
            Store128,
            Store128Far,

            // Structures and arrays. An extra word has the type of what is new.
            /// Has the values of `c` slots from `b` on.
            StructNew,
            StructNewDefault,
            StructGet,
            StructGet8S,
            StructGet8U,
            StructGet16S,
            StructGet16U,
            StructGet128,
            StructSet,
            StructSet128,
            ArrayNew,
            ArrayNewDefault,
            ArrayNewFixed,
            ArrayNewData,
            ArrayNewElem,
            ArrayGet,
            ArrayGetS,
            ArraySet,
            ArrayLen,
            ArrayFill,
            ArrayCopy,
            ArrayInitData,
            ArrayInitElem,

            Atomic,
            /// `i64.add128` and `i64.sub128`, on pairs from `b` and `c` on.
            Add128,
            Sub128,
            MulWideS,
            MulWideU,
        }
    };
}
numeric_ops!(define_code);

/// Where a call or a branch in a function's code goes.
#[derive(Clone, Copy, Debug, Default)]
pub struct Body {
    pub entry: u32,
    /// How many slots the frame has, for parameters, locals and operands.
    pub slots: u32,
    pub params: u32,
    /// Parameters and locals.
    pub locals: u32,
}

/// A part of the code in which exceptions are caught.
#[derive(Clone, Debug)]
pub struct Region {
    pub start: u32,
    pub end: u32,
    /// The region this one is inside of.
    pub outer: Option<u32>,
    /// The region that gets what this one does not catch.
    pub next: Option<u32>,
    pub catches: Vec<Catch>,
}

#[derive(Clone, Copy, Debug)]
pub struct Catch {
    /// `None` catches everything.
    pub tag: Option<u32>,
    /// Where the values of the exception go.
    pub payload: u16,
    /// Where a reference to it goes.
    pub reference: Option<u16>,
    pub target: u32,
}

const _: () = assert!(size_of::<Op>() == 8);
