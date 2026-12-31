use crate::heap::ElementKind;
use crate::syntax::ast::{BinaryOp, MethodKind, Phase};
use crate::vm::decorator::Initializers;

/// How a finished `yield` was resumed, as pushed above the value sent in.
pub const RESUME_NEXT: f64 = 0.0;
pub const RESUME_THROW: f64 = 1.0;
pub const RESUME_RETURN: f64 = 2.0;

/// Why a `finally` block runs. Larger numbers stand for jumps out of the `try`.
pub const FINALLY_NORMAL: i32 = 0;
pub const FINALLY_THROW: i32 = 1;

/// One instruction.
///
/// The first part of them is for a stack machine. Comments show the operand
/// stack before and after, top last. Jump targets are absolute instruction
/// indices. Iterators live in three locals from `slot`: the object, its `next`
/// method, and whether it is finished.
///
/// The second part works on the registers of the frame, which are the running
/// function, `this`, the locals and the places of the operand stack. The
/// compiler emits none of these itself. `lower.rs` puts them in the place of
/// the common ones of the first part, and only the others are left to run.
#[derive(Clone, Copy, Debug)]
pub enum Op {
    Const(u32),
    Int(i32),
    Undefined,
    Null,
    True,
    False,
    Empty,

    /// `a -> `
    Pop,
    /// `a -> a a`
    Dup,
    /// `a b -> a b a b`
    Dup2,
    /// `a b -> b a`
    Swap,
    /// `a b c -> c a b`
    Rot3,
    /// `a b c d -> d a b c`
    Rot4,
    /// `a b -> b`
    Nip,

    LoadLocal(u32),
    /// `a -> `
    StoreLocal(u32),
    LoadEnv {
        depth: u16,
        slot: u32,
    },
    /// `a -> `
    StoreEnv {
        depth: u16,
        slot: u32,
    },
    /// An imported variable.
    LoadReference {
        depth: u16,
        slot: u32,
    },
    /// Throws unless the top of the stack is initialized. Names the variable.
    CheckInitialized(u32),
    /// The same for `this` in derived constructors.
    CheckThis,
    /// Throws because of an assignment to a constant.
    ThrowConstant(u32),
    /// Enters a new environment filled from a template.
    PushEnv(u32),
    PopEnv,
    /// Replaces the environment by a copy, for the next loop iteration.
    CopyEnv,

    LoadGlobal(u32),
    LoadGlobalOrUndefined(u32),
    /// `a -> `
    StoreGlobal(u32),
    /// `a -> `
    InitGlobalLexical(u32),
    DeclareGlobalVar(u32),
    /// `function -> `
    DeclareGlobalFunction(u32),
    DeclareEvalVar {
        depth: u16,
        name: u32,
    },

    /// Looks a name up in `with` objects. `-> object | Empty`
    ResolveDynamic(u32),
    /// `object -> value`
    LoadDynamic(u32),
    /// `object -> function this`
    LoadDynamicCallee(u32),
    /// `object value -> `
    StoreDynamic(u32),
    /// `object -> bool`
    DeleteDynamic(u32),
    /// `name -> bool`, for names that are not variables of a function.
    DeleteGlobal(u32),

    LoadThis,
    LoadCallee,
    LoadNewTarget,
    LoadGlobalThis,

    /// `object -> value`
    GetProperty(u32),
    /// `object -> function object`
    GetMethod(u32),
    /// `object value -> value`
    SetProperty(u32),
    /// `string... -> string`
    JoinStrings(u32),
    /// `object key -> value`
    GetIndex,
    /// `object key -> function object`
    GetIndexMethod,
    /// `object key value -> value`
    SetIndex,
    /// `object key -> object key`, with the key ready for repeated use.
    PrepareIndex,
    /// `object key -> bool`
    DeleteIndex,
    /// `function -> base`: where `super.name` in the function is looked up.
    SuperBase,
    /// `this key base -> value`
    GetSuper,
    /// `this key base value -> value`
    SetSuper,
    /// `object name -> value`
    GetPrivate,
    /// `object name value -> value`
    SetPrivate,
    /// `object name -> bool`
    HasPrivate,
    /// `object name value -> object`
    DefinePrivate,
    /// `object name function -> object`
    DefinePrivateMethod(MethodKind),
    NewPrivateName(u32),

    /// With room for this many properties.
    NewObject(u16),
    /// `value... -> object`, with the names of a literal.
    NewObjectOf {
        count: u16,
        literal: u16,
    },
    /// With room for this many elements.
    NewArray(u16),
    /// `object value -> object`
    DefineField(u32),
    /// `object key value -> object`
    DefineIndex,
    /// `object key function -> object`, also making `object` the home object.
    DefineMethod {
        kind: MethodKind,
        enumerable: bool,
    },
    /// `object key name -> object`: a getter and setter for a private field.
    DefineAccessorField,
    /// `key name -> pair`: the same for an accessor with a private name.
    AccessorPair,
    /// `object name value -> object`, for a private method with a name or a pair.
    InstallPrivate(MethodKind),
    /// `(decorator receiver)... -> record`: see `vm/decorator.rs`, also for the next ones.
    NewDecorations(u32),
    /// `constructor prototype (decorator receiver)... key value record -> constructor prototype`
    AddClassElement {
        kind: ElementKind,
        is_static: bool,
        count: u16,
    },
    /// `constructor prototype record -> constructor prototype`
    DecorateElements,
    /// `record -> value`
    DecoratedElement(u32),
    /// `constructor prototype record -> class prototype`
    DecorateClass,
    /// `this key value record -> this key value`
    InitializeElement(u32),
    /// `this record -> this`
    RunInitializers(Initializers),
    /// `object value -> object`
    SetPrototype,
    /// `object source -> object`
    CopyProperties,
    /// `source key... -> rest`
    ObjectRest(u32),
    /// `array value -> array`
    ArrayPush,
    ArrayHole,
    /// `array iterable -> array`
    ArraySpread,
    /// `a -> key`
    ToPropertyKey,

    Closure(u32),
    /// `key function -> key function`, or with `under`, `key class prototype`.
    NameFromKey {
        under: bool,
    },
    /// `superclass -> prototype-parent constructor-parent`
    ClassHeritage,
    ClassDefaults,
    /// `prototype-parent constructor-parent -> constructor prototype`
    CreateClass(u32),
    /// `constructor prototype function -> constructor prototype`
    SetInstanceInit,
    /// `object function -> object function`: sets the home object.
    SetHome,

    /// `function this argument... -> value`
    Call(u32),
    /// The same for a call in tail position, which takes the place of the caller.
    TailCall(u32),
    /// `function this array -> value`
    CallSpread,
    /// The same with a list only at the end, after as many arguments:
    /// `function this argument... iterable -> value`
    CallSpreadLast(u32),
    /// `function argument... iterable -> object`
    NewSpreadLast(u32),
    /// `function Empty argument... -> object`
    New(u32),
    /// `function array -> object`
    NewSpread,
    /// `active-function -> parent`
    SuperConstructor,
    /// `parent new.target array -> object`
    SuperCall,
    /// Passes all arguments on to the parent constructor.
    DefaultSuperCall,
    /// `object this -> object`: throws if `this` was initialized already.
    CheckSuperOnce,
    /// `this constructor -> this initializer this`, or jumps without one: `-> this`
    LoadFieldInit(u32),
    /// A call that is `eval` if the function turns out to be. Has an eval scope.
    CallEval {
        count: u16,
        scope: u32,
    },
    CallEvalSpread(u32),
    /// `value this -> result` of a derived constructor.
    Not,
    Negate,
    ToNumber,
    ToNumeric,
    BitNot,
    Typeof,
    Increment,
    Decrement,
    /// Adds one to a local in place.
    IncrementLocal(u32),
    ToString,
    Add,
    Sub,
    Mul,
    Div,
    Binary(BinaryOp),
    Lt,
    StrictEq,

    /// Jumps to the `case` for the value of a local (later: a register), if the
    /// table has one.
    Switch {
        value: u16,
        table: u32,
    },
    Jump(u32),
    /// Jumps backwards. A safe point for collection and interruption.
    Loop(u32),
    /// `a -> `
    JumpIfFalse(u32),
    /// `a -> `
    JumpIfTrue(u32),
    /// `a -> a`, or falls through: `a -> `
    JumpIfFalseKeep(u32),
    JumpIfTrueKeep(u32),
    JumpUnlessNullishKeep(u32),
    /// `a -> a`, or falls through if undefined: `a -> `
    JumpUnlessUndefinedKeep(u32),
    /// `nullish -> ` when jumping, otherwise `a -> a`
    JumpIfNullishPop(u32),
    /// `nullish this -> ` when jumping, otherwise `function this -> function this`
    JumpIfCalleeNullish(u32),
    /// `Empty -> ` when jumping, otherwise `a -> a`
    JumpIfEmptyPop(u32),
    /// `Empty a -> a` when jumping, otherwise `object a -> object a`
    JumpIfBaseEmpty(u32),
    /// `a b -> `: jumps unless the comparison holds.
    JumpUnless {
        op: BinaryOp,
        target: u32,
    },

    Return,
    /// `value this -> `: returns from the constructor of a derived class.
    ReturnDerived,
    Throw,
    /// `message -> `
    ThrowError(ErrorCode),
    /// Catches exceptions at the target: `-> exception`
    PushTry(u32),
    PopTry,
    /// Continues throwing if the `finally` in these two locals was entered by a throw.
    EndFinally(u32),
    /// Throws a TypeError for undefined and null.
    CheckCoercible,

    /// `iterable -> `
    GetIterator(u32),
    GetAsyncIterator(u32),
    /// Pushes the next value or jumps.
    IteratorStep {
        slot: u16,
        target: u32,
    },
    /// Pushes the next value, or undefined once finished.
    IteratorValue(u32),
    /// Pushes an array with the remaining values.
    IteratorRest(u32),
    IteratorClose(u32),
    /// `exception -> !`: closes the iterator, ignoring errors, and rethrows.
    IteratorCloseThrow(u32),
    /// Calls `next`. `-> result`
    IteratorNext(u32),
    /// Calls `return`. `-> result | Empty`
    IteratorReturn(u32),
    /// `result -> value`, or jumps when done.
    IteratorResult {
        slot: u16,
        target: u32,
    },
    /// Throws unless the top is an object.
    CheckObject,
    /// `a -> object`
    ToObject,
    /// `object -> `
    GetForIn(u32),
    ForInStep {
        slot: u16,
        target: u32,
    },

    /// Makes the generator object and returns it to the caller.
    InitialYield,
    /// `value -> value how`
    Yield,
    /// The same, passing an iterator result through as it is.
    YieldResult,
    /// `value how -> value`: jumps on next, throws on throw, falls through on return.
    AfterYield(u32),
    /// `value -> value`
    Await,
    /// One step of `yield*`, with the resumption in `slot + 3` (how) and `slot + 4`.
    /// `-> result | Empty`
    DelegateCall(u32),
    /// `result -> result`, or jumps with the final value: `result -> value`
    DelegateDone(u32),
    /// `result -> value`
    IteratorResultValue,

    CreateArguments,
    CreateRest(u32),
    /// The length of the `arguments` of a function that has no object for them,
    /// unless it had to be made after all, which is in the local: `-> number`
    ArgumentsLength(u32),
    /// One of them: `key -> value`
    GetArgument(u32),
    /// Calls `apply` with them: `apply function this -> value`
    ApplyArguments(u32),
    TemplateObject(u32),
    RegExp(u32),
    /// `specifier options -> promise`
    ImportCall(Phase),
    ImportMeta,

    NewDisposableStack,
    /// `value -> `: remembers a `using` value in the stack in the local.
    AddDisposable {
        slot: u32,
        is_async: bool,
    },
    /// Disposes of the resources in `slot`, with the pending completion in
    /// `slot + 1`. Pushes something to await, or Empty when finished.
    DisposeStep(u32),
    /// `exception -> `
    DisposeError(u32),

    /// Ends the frame above this many locals and operands, for the instructions above.
    Stack(u32),
    /// Gives the frame its full size again, for the instructions below.
    Registers,

    Move {
        to: u16,
        from: u16,
    },
    /// Copies one register to `to`, and then another one to that after it.
    MoveTwo {
        to: u16,
        first: u16,
        second: u16,
    },
    Exchange {
        a: u16,
        b: u16,
    },
    LoadInt {
        to: u16,
        value: i32,
    },
    LoadConstant {
        to: u16,
        index: u32,
    },
    LoadVariable {
        depth: u8,
        to: u16,
        slot: u32,
    },
    StoreVariable {
        depth: u8,
        from: u16,
        slot: u32,
    },
    LoadImport {
        depth: u8,
        to: u16,
        slot: u32,
    },
    CheckVariable {
        value: u16,
        name: u32,
    },
    CheckThisIn(u16),
    CheckCoercibleIn(u16),
    LoadGlobalTo {
        to: u16,
        site: u32,
    },
    StoreGlobalFrom {
        from: u16,
        site: u32,
    },

    GetNamed {
        to: u16,
        object: u16,
        site: u16,
    },
    /// Puts the object into the register after the function.
    GetNamedMethod {
        to: u16,
        object: u16,
        site: u16,
    },
    SetNamed {
        object: u16,
        value: u16,
        site: u16,
    },
    GetPosition {
        to: u16,
        object: u16,
        index: u16,
    },
    GetElement {
        to: u16,
        object: u16,
        key: u16,
    },
    /// `made` is the local for the object, see `ArgumentsLength`.
    LoadArgumentsLength {
        to: u16,
        made: u16,
    },
    LoadArgument {
        to: u16,
        key: u16,
        made: u16,
    },
    GetElementMethod {
        to: u16,
        object: u16,
        key: u16,
    },
    SetElement {
        object: u16,
        key: u16,
        value: u16,
    },
    GetPrivateTo {
        to: u16,
        object: u16,
        name: u16,
    },
    SetPrivateTo {
        object: u16,
        name: u16,
        value: u16,
    },
    NewObjectTo {
        to: u16,
        count: u16,
    },
    /// Makes the object of a literal from the values from `first` on.
    NewObjectFrom {
        to: u16,
        first: u16,
        literal: u16,
    },
    /// Joins the strings in as many registers.
    JoinRegisters {
        to: u16,
        first: u16,
        count: u16,
    },
    NewArrayTo {
        to: u16,
        count: u16,
    },
    DefineNamed {
        object: u16,
        value: u16,
        site: u16,
    },
    Append {
        array: u16,
        value: u16,
    },
    NewFunction {
        to: u16,
        index: u32,
    },

    /// Calls the function in a register with `this` and the arguments in those
    /// after it. The result takes its place.
    CallAt {
        callee: u16,
        count: u16,
    },
    /// The same with undefined for `this`, which nobody has put there yet.
    CallFunctionAt {
        callee: u16,
        count: u16,
    },
    TailCallAt {
        callee: u16,
        count: u16,
    },
    NewAt {
        callee: u16,
        count: u16,
    },
    ReturnRegister(u16),
    ReturnConstant(u32),

    NotRegister {
        to: u16,
        from: u16,
    },
    NegateRegister {
        to: u16,
        from: u16,
    },
    BitNotRegister {
        to: u16,
        from: u16,
    },
    TypeofRegister {
        to: u16,
        from: u16,
    },
    ToNumberRegister {
        to: u16,
        from: u16,
    },
    ToNumericRegister {
        to: u16,
        from: u16,
    },
    ToStringRegister {
        to: u16,
        from: u16,
    },
    IncrementRegister {
        to: u16,
        from: u16,
    },
    DecrementRegister {
        to: u16,
        from: u16,
    },
    AddRegisters {
        to: u16,
        left: u16,
        right: u16,
    },
    SubRegisters {
        to: u16,
        left: u16,
        right: u16,
    },
    MulRegisters {
        to: u16,
        left: u16,
        right: u16,
    },
    DivRegisters {
        to: u16,
        left: u16,
        right: u16,
    },
    MulConstant {
        to: u16,
        left: u16,
        constant: u16,
    },
    DivConstant {
        to: u16,
        left: u16,
        constant: u16,
    },
    AddConstant {
        to: u16,
        left: u16,
        constant: u16,
    },
    SubConstant {
        to: u16,
        left: u16,
        constant: u16,
    },
    Compute {
        op: BinaryOp,
        to: u16,
        left: u16,
        right: u16,
    },
    ComputeConstant {
        op: BinaryOp,
        to: u16,
        left: u16,
        constant: u16,
    },

    JumpIfTruthy {
        condition: u16,
        target: u32,
    },
    JumpIfFalsy {
        condition: u16,
        target: u32,
    },
    JumpUnlessNullish {
        value: u16,
        target: u32,
    },
    JumpUnlessUndefined {
        value: u16,
        target: u32,
    },
    JumpIfNullish {
        value: u16,
        target: u32,
    },
    JumpIfEmpty {
        value: u16,
        target: u32,
    },
    /// Goes on with the next instruction, a jump, if the comparison gives `when`,
    /// and with the one after that otherwise.
    JumpIfCompared {
        op: BinaryOp,
        when: bool,
        left: u16,
        right: u16,
    },
    JumpIfConstant {
        op: BinaryOp,
        when: bool,
        left: u16,
        constant: u16,
    },
    /// The same for `===`, and by numbers mostly for `<`, which are by far the
    /// most common.
    JumpIfSame {
        when: bool,
        left: u16,
        right: u16,
    },
    JumpIfSameConstant {
        when: bool,
        left: u16,
        constant: u16,
    },
    JumpIfLess {
        when: bool,
        left: u16,
        right: u16,
    },
    /// The same if a property of an object is true or not.
    JumpIfNamed {
        when: bool,
        object: u16,
        site: u16,
    },
    /// Loads the next value of an iterator and skips the next instruction, a
    /// jump. Without a value it goes on with that.
    Step {
        slot: u16,
        to: u16,
    },
}

const _: () = assert!(size_of::<Op>() == 8);

impl Op {
    /// The instruction this one can lead to besides the next.
    pub fn target(&self) -> Option<u32> {
        // A copy is as good as the original for looking.
        let mut copy = *self;
        copy.target_mut().map(|target| *target)
    }

    pub fn target_mut(&mut self) -> Option<&mut u32> {
        match self {
            Self::Jump(target)
            | Self::Loop(target)
            | Self::JumpIfFalse(target)
            | Self::JumpIfTrue(target)
            | Self::JumpIfFalseKeep(target)
            | Self::JumpIfTrueKeep(target)
            | Self::JumpUnlessNullishKeep(target)
            | Self::JumpUnlessUndefinedKeep(target)
            | Self::JumpIfNullishPop(target)
            | Self::JumpIfCalleeNullish(target)
            | Self::JumpIfEmptyPop(target)
            | Self::JumpIfBaseEmpty(target)
            | Self::JumpUnless { target, .. }
            | Self::PushTry(target)
            | Self::IteratorStep { target, .. }
            | Self::IteratorResult { target, .. }
            | Self::ForInStep { target, .. }
            | Self::AfterYield(target)
            | Self::DelegateDone(target)
            | Self::LoadFieldInit(target)
            | Self::JumpIfTruthy { target, .. }
            | Self::JumpIfFalsy { target, .. }
            | Self::JumpUnlessNullish { target, .. }
            | Self::JumpUnlessUndefined { target, .. }
            | Self::JumpIfNullish { target, .. }
            | Self::JumpIfEmpty { target, .. } => Some(target),
            _ => None,
        }
    }

    /// The register for the result of an instruction that does nothing but compute it.
    pub fn result_mut(&mut self) -> Option<&mut u16> {
        match self {
            Self::Move { to, .. }
            | Self::LoadInt { to, .. }
            | Self::LoadConstant { to, .. }
            | Self::LoadVariable { to, .. }
            | Self::LoadImport { to, .. }
            | Self::LoadGlobalTo { to, .. }
            | Self::GetNamed { to, .. }
            | Self::GetPosition { to, .. }
            | Self::GetElement { to, .. }
            | Self::LoadArgumentsLength { to, .. }
            | Self::LoadArgument { to, .. }
            | Self::GetPrivateTo { to, .. }
            | Self::NewObjectTo { to, .. }
            | Self::NewObjectFrom { to, .. }
            | Self::JoinRegisters { to, .. }
            | Self::NewArrayTo { to, .. }
            | Self::NewFunction { to, .. }
            | Self::NotRegister { to, .. }
            | Self::NegateRegister { to, .. }
            | Self::BitNotRegister { to, .. }
            | Self::TypeofRegister { to, .. }
            | Self::ToNumberRegister { to, .. }
            | Self::ToNumericRegister { to, .. }
            | Self::ToStringRegister { to, .. }
            | Self::IncrementRegister { to, .. }
            | Self::DecrementRegister { to, .. }
            | Self::AddRegisters { to, .. }
            | Self::SubRegisters { to, .. }
            | Self::MulRegisters { to, .. }
            | Self::DivRegisters { to, .. }
            | Self::MulConstant { to, .. }
            | Self::DivConstant { to, .. }
            | Self::AddConstant { to, .. }
            | Self::SubConstant { to, .. }
            | Self::Compute { to, .. }
            | Self::ComputeConstant { to, .. } => Some(to),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorCode {
    DeleteSuper,
    AssignToCall,
}
