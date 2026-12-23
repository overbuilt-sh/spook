//! What a module may have, as all browsers agreed:
//! <https://webassembly.github.io/spec/js-api/#limits>

pub const MODULE_BYTES: usize = 1 << 30;
pub const TYPES: usize = 1_000_000;
pub const GROUP_TYPES: usize = 1_000_000;
pub const SUBTYPE_DEPTH: u8 = 63;
pub const FUNCTIONS: usize = 1_000_000;
pub const IMPORTS: usize = 1_000_000;
pub const EXPORTS: usize = 1_000_000;
pub const GLOBALS: usize = 1_000_000;
pub const TAGS: usize = 1_000_000;
pub const DATA_SEGMENTS: usize = 100_000;
pub const ELEMENT_SEGMENTS: usize = 10_000_000;
pub const TABLES: usize = 100_000;
/// Only matters once a table is made.
pub const TABLE_SIZE: u64 = 10_000_000;
pub const MEMORIES: usize = 100;
pub const PARAMS: usize = 1_000;
pub const RESULTS: usize = 1_000;
pub const FUNCTION_BYTES: usize = 7_654_321;
pub const LOCALS: usize = 50_000;
pub const FIELDS: usize = 10_000;
pub const ARRAY_OPERANDS: u32 = 10_000;

/// In pages, of a memory with 32-bit and with 64-bit addresses.
pub const MEMORY_32: u64 = 1 << 16;
pub const MEMORY_64: u64 = 1 << 48;

/// Slots in the frame of a function. The specification has no limit, but
/// allows engines to have some.
pub const FRAME_SLOTS: u32 = 1 << 16;
