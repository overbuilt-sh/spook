//! Types, their equivalence and subtyping:
//! <https://webassembly.github.io/spec/core/valid/types.html>

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

/// A type definition in a [`TypeTable`]. Equivalent types have the same number.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TypeId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Heap {
    Func,
    NoFunc,
    Extern,
    NoExtern,
    Any,
    Eq,
    I31,
    Struct,
    Array,
    None,
    Exn,
    NoExn,
    Type(TypeId),
    /// What unreachable code finds where it needs a reference.
    Bottom,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RefType {
    pub nullable: bool,
    pub heap: Heap,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ValType {
    I32,
    I64,
    F32,
    F64,
    V128,
    Ref(RefType),
    /// What unreachable code finds on the stack.
    Bottom,
}

impl RefType {
    pub const FUNC: Self = Self { nullable: true, heap: Heap::Func };
    pub const EXTERN: Self = Self { nullable: true, heap: Heap::Extern };
    pub const EXN: Self = Self { nullable: true, heap: Heap::Exn };

    pub const fn non_null(self) -> Self {
        Self { nullable: false, ..self }
    }
}

impl ValType {
    pub const FUNC: Self = Self::Ref(RefType::FUNC);
    pub const EXTERN: Self = Self::Ref(RefType::EXTERN);

    pub fn is_ref(self) -> bool {
        matches!(self, Self::Ref(_) | Self::Bottom)
    }

    pub fn as_ref(self) -> Option<RefType> {
        match self {
            Self::Ref(ty) => Some(ty),
            _ => None,
        }
    }

    /// Whether variables of the type have a value to start with.
    pub fn has_default(self) -> bool {
        !matches!(self, Self::Ref(RefType { nullable: false, .. }))
    }

    /// How many slots of the interpreter's stack a value takes.
    pub fn slots(self) -> u32 {
        if self == Self::V128 { 2 } else { 1 }
    }
}

/// The slots that values of these types take.
pub fn slots(types: &[ValType]) -> usize {
    types.iter().map(|ty| ty.slots() as usize).sum()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Storage {
    I8,
    I16,
    Value(ValType),
}

impl Storage {
    pub fn unpacked(self) -> ValType {
        match self {
            Self::I8 | Self::I16 => ValType::I32,
            Self::Value(ty) => ty,
        }
    }

    pub fn is_packed(self) -> bool {
        !matches!(self, Self::Value(_))
    }

    /// In bytes, as in a data segment.
    pub fn size(self) -> usize {
        match self {
            Self::I8 => 1,
            Self::I16 => 2,
            Self::Value(ValType::I32 | ValType::F32) => 4,
            Self::Value(ValType::V128) => 16,
            Self::Value(_) => 8,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Field {
    pub storage: Storage,
    pub mutable: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct FuncType {
    pub params: Box<[ValType]>,
    pub results: Box<[ValType]>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Composite {
    Func(FuncType),
    Struct(Box<[Field]>),
    Array(Field),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SubType {
    pub is_final: bool,
    pub supertype: Option<TypeId>,
    pub composite: Composite,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub min: u64,
    pub max: Option<u64>,
}

impl Limits {
    fn matches(&self, expected: &Self) -> bool {
        self.min >= expected.min
            && expected.max.is_none_or(|expected| self.max.is_some_and(|max| max <= expected))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemoryType {
    /// In pages.
    pub limits: Limits,
    /// Addresses are 64-bit.
    pub is_64: bool,
    pub is_shared: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TableType {
    pub limits: Limits,
    pub is_64: bool,
    pub element: RefType,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GlobalType {
    pub value: ValType,
    pub mutable: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExternType {
    Func(TypeId),
    Table(TableType),
    Memory(MemoryType),
    Global(GlobalType),
    Tag(TypeId),
}

/// Marks a reference to a member of the group it is in.
const IN_GROUP: u32 = 1 << 31;

/// Type definitions without duplicates. Two definitions are the same if the
/// recursive groups they are in are.
#[derive(Clone, Debug, Default)]
pub struct TypeTable {
    types: Vec<SubType>,
    /// How many supertypes each has.
    depths: Vec<u8>,
    /// Where each group starts, by its types with references into the group
    /// itself made relative.
    groups: HashMap<Arc<[SubType]>, u32>,
    order: Vec<Arc<[SubType]>>,
}

impl std::ops::Index<TypeId> for TypeTable {
    type Output = SubType;
    #[inline]
    fn index(&self, id: TypeId) -> &SubType {
        &self.types[id.0 as usize]
    }
}

impl TypeTable {
    pub fn len(&self) -> usize {
        self.types.len()
    }

    pub fn is_empty(&self) -> bool {
        self.types.is_empty()
    }

    /// Adds a group whose types refer to each other as if it started at
    /// `start`. Returns where it really is.
    pub fn add_group(&mut self, mut group: Vec<SubType>, start: u32) -> TypeId {
        let end = start + group.len() as u32;
        for ty in &mut group {
            map_types(ty, &mut |id| {
                if (start..end).contains(&id.0) { TypeId((id.0 - start) | IN_GROUP) } else { id }
            });
        }
        self.intern(group.into())
    }

    fn intern(&mut self, group: Arc<[SubType]>) -> TypeId {
        if let Some(start) = self.groups.get(&group) {
            return TypeId(*start);
        }
        let start = self.types.len() as u32;
        for ty in group.iter() {
            let mut ty = ty.clone();
            map_types(&mut ty, &mut |id| absolute(id, start));
            let depth = ty.supertype.map_or(0, |parent| self.depths[parent.0 as usize].saturating_add(1));
            self.types.push(ty);
            self.depths.push(depth);
        }
        self.order.push(Arc::clone(&group));
        self.groups.insert(group, start);
        TypeId(start)
    }

    /// Adds all types of another table. Returns what their numbers are here.
    pub fn import(&mut self, other: &Self) -> Vec<TypeId> {
        let mut map: Vec<TypeId> = Vec::with_capacity(other.types.len());
        for group in &other.order {
            let mut types = group.to_vec();
            for ty in &mut types {
                map_types(ty, &mut |id| if id.0 & IN_GROUP != 0 { id } else { map[id.0 as usize] });
            }
            let start = self.intern(types.into());
            map.extend((0..group.len() as u32).map(|i| TypeId(start.0 + i)));
        }
        map
    }

    /// The number of a function type on its own in a group.
    pub fn add_function(&mut self, ty: FuncType) -> TypeId {
        let ty = SubType { is_final: true, supertype: None, composite: Composite::Func(ty) };
        self.intern([ty].into())
    }

    /// The number of an array type on its own in a group.
    pub fn add_array(&mut self, field: Field) -> TypeId {
        let ty = SubType { is_final: true, supertype: None, composite: Composite::Array(field) };
        self.intern([ty].into())
    }

    pub fn depth(&self, id: TypeId) -> u8 {
        self.depths[id.0 as usize]
    }

    pub fn func(&self, id: TypeId) -> Option<&FuncType> {
        match &self[id].composite {
            Composite::Func(ty) => Some(ty),
            _ => None,
        }
    }

    pub fn fields(&self, id: TypeId) -> Option<&[Field]> {
        match &self[id].composite {
            Composite::Struct(fields) => Some(fields),
            _ => None,
        }
    }

    pub fn array(&self, id: TypeId) -> Option<Field> {
        match &self[id].composite {
            Composite::Array(field) => Some(*field),
            _ => None,
        }
    }

    // Subtyping.

    #[inline]
    pub fn is_subtype(&self, mut id: TypeId, of: TypeId) -> bool {
        while id != of {
            match self[id].supertype {
                Some(parent) if self.depth(id) > self.depth(of) => id = parent,
                _ => return false,
            }
        }
        true
    }

    pub fn heap_matches(&self, heap: Heap, expected: Heap) -> bool {
        use Heap::*;
        if heap == expected {
            return true;
        }
        match (heap, expected) {
            (Type(id), Type(of)) => self.is_subtype(id, of),
            (Type(_), Bottom) => false,
            (Type(id), _) => match self[id].composite {
                Composite::Func(_) => expected == Func,
                Composite::Struct(_) => matches!(expected, Struct | Eq | Any),
                Composite::Array(_) => matches!(expected, Array | Eq | Any),
            },
            (None, Type(of)) => !matches!(self[of].composite, Composite::Func(_)),
            (NoFunc, Type(of)) => matches!(self[of].composite, Composite::Func(_)),
            (Bottom, _) => true,
            (None, Any | Eq | I31 | Struct | Array) => true,
            (I31 | Struct | Array, Eq | Any) | (Eq, Any) => true,
            (NoFunc, Func) | (NoExtern, Extern) | (NoExn, Exn) => true,
            _ => false,
        }
    }

    pub fn ref_matches(&self, ty: RefType, expected: RefType) -> bool {
        (expected.nullable || !ty.nullable) && self.heap_matches(ty.heap, expected.heap)
    }

    #[inline]
    pub fn matches(&self, ty: ValType, expected: ValType) -> bool {
        match (ty, expected) {
            (ValType::Ref(ty), ValType::Ref(expected)) => self.ref_matches(ty, expected),
            (ValType::Bottom, _) => true,
            _ => ty == expected,
        }
    }

    fn all_match(&self, types: &[ValType], expected: &[ValType]) -> bool {
        types.len() == expected.len() && types.iter().zip(expected).all(|(a, b)| self.matches(*a, *b))
    }

    fn storage_matches(&self, ty: Storage, expected: Storage) -> bool {
        match (ty, expected) {
            (Storage::Value(ty), Storage::Value(expected)) => self.matches(ty, expected),
            _ => ty == expected,
        }
    }

    pub fn field_matches(&self, ty: Field, expected: Field) -> bool {
        ty.mutable == expected.mutable
            && self.storage_matches(ty.storage, expected.storage)
            && (!ty.mutable || self.storage_matches(expected.storage, ty.storage))
    }

    /// Whether elements of one array may be copied to another.
    pub fn may_copy(&self, from: Storage, to: Storage) -> bool {
        self.storage_matches(from, to)
    }

    /// Whether a type may say that it is a subtype of another.
    pub fn may_extend(&self, ty: &Composite, parent: &Composite) -> bool {
        match (ty, parent) {
            (Composite::Func(ty), Composite::Func(parent)) => {
                self.all_match(&parent.params, &ty.params) && self.all_match(&ty.results, &parent.results)
            }
            (Composite::Struct(fields), Composite::Struct(parent)) => {
                fields.len() >= parent.len()
                    && fields.iter().zip(parent).all(|(a, b)| self.field_matches(*a, *b))
            }
            (Composite::Array(field), Composite::Array(parent)) => self.field_matches(*field, *parent),
            _ => false,
        }
    }

    /// Whether something of a type can be imported where another is expected.
    pub fn extern_matches(&self, ty: &ExternType, expected: &ExternType) -> bool {
        let same = |a: ValType, b: ValType| self.matches(a, b) && self.matches(b, a);
        match (ty, expected) {
            (ExternType::Func(ty), ExternType::Func(expected)) => self.is_subtype(*ty, *expected),
            (ExternType::Tag(ty), ExternType::Tag(expected)) => ty == expected,
            (ExternType::Global(ty), ExternType::Global(expected)) => {
                ty.mutable == expected.mutable
                    && self.matches(ty.value, expected.value)
                    && (!ty.mutable || same(ty.value, expected.value))
            }
            (ExternType::Memory(ty), ExternType::Memory(expected)) => {
                (ty.is_64, ty.is_shared) == (expected.is_64, expected.is_shared)
                    && ty.limits.matches(&expected.limits)
            }
            (ExternType::Table(ty), ExternType::Table(expected)) => {
                ty.is_64 == expected.is_64
                    && ty.limits.matches(&expected.limits)
                    && same(ValType::Ref(ty.element), ValType::Ref(expected.element))
            }
            _ => false,
        }
    }
}

fn absolute(id: TypeId, start: u32) -> TypeId {
    if id.0 & IN_GROUP != 0 { TypeId((id.0 & !IN_GROUP) + start) } else { id }
}

/// Replaces all references to types.
fn map_types(ty: &mut SubType, map: &mut dyn FnMut(TypeId) -> TypeId) {
    let value = |ty: &mut ValType, map: &mut dyn FnMut(TypeId) -> TypeId| {
        if let ValType::Ref(RefType { heap: Heap::Type(id), .. }) = ty {
            *id = map(*id);
        }
    };
    ty.supertype = ty.supertype.map(&mut *map);
    let field = |field: &mut Field, map: &mut dyn FnMut(TypeId) -> TypeId| {
        if let Storage::Value(ty) = &mut field.storage {
            value(ty, map);
        }
    };
    match &mut ty.composite {
        Composite::Func(ty) => {
            ty.params.iter_mut().chain(&mut ty.results).for_each(|ty| value(ty, map));
        }
        Composite::Struct(fields) => fields.iter_mut().for_each(|f| field(f, map)),
        Composite::Array(element) => field(element, map),
    }
}

/// Types of a module as types of a store.
pub(crate) struct Renumber<'a>(pub &'a [TypeId]);

impl Renumber<'_> {
    pub fn id(&self, id: TypeId) -> TypeId {
        self.0[id.0 as usize]
    }

    pub fn reference(&self, ty: RefType) -> RefType {
        let heap = if let Heap::Type(id) = ty.heap { Heap::Type(self.id(id)) } else { ty.heap };
        RefType { heap, ..ty }
    }

    pub fn value(&self, ty: ValType) -> ValType {
        if let ValType::Ref(ty) = ty { ValType::Ref(self.reference(ty)) } else { ty }
    }

    pub fn global(&self, ty: GlobalType) -> GlobalType {
        GlobalType { value: self.value(ty.value), ..ty }
    }

    pub fn table(&self, ty: TableType) -> TableType {
        TableType { element: self.reference(ty.element), ..ty }
    }

    pub fn external(&self, ty: &ExternType) -> ExternType {
        match ty {
            ExternType::Func(id) => ExternType::Func(self.id(*id)),
            ExternType::Tag(id) => ExternType::Tag(self.id(*id)),
            ExternType::Global(ty) => ExternType::Global(self.global(*ty)),
            ExternType::Table(ty) => ExternType::Table(self.table(*ty)),
            ExternType::Memory(ty) => ExternType::Memory(*ty),
        }
    }
}

impl fmt::Display for Heap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Self::Type(id) = self {
            return write!(f, "{}", id.0);
        }
        f.write_str(&format!("{self:?}").to_lowercase())
    }
}

impl fmt::Display for ValType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ref(RefType { nullable: true, heap }) if !matches!(heap, Heap::Type(_)) => {
                write!(f, "{}", RefName(*heap))
            }
            Self::Ref(RefType { nullable, heap }) => {
                write!(f, "(ref {}{heap})", if *nullable { "null " } else { "" })
            }
            _ => f.write_str(&format!("{self:?}").to_lowercase()),
        }
    }
}

struct RefName(Heap);

impl fmt::Display for RefName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self.0 {
            Heap::Func => "funcref",
            Heap::NoFunc => "nullfuncref",
            Heap::Extern => "externref",
            Heap::NoExtern => "nullexternref",
            Heap::Any => "anyref",
            Heap::Eq => "eqref",
            Heap::I31 => "i31ref",
            Heap::Struct => "structref",
            Heap::Array => "arrayref",
            Heap::None => "nullref",
            Heap::Exn => "exnref",
            Heap::NoExn => "nullexnref",
            Heap::Type(_) | Heap::Bottom => "ref",
        })
    }
}
