//! What can go wrong, named as the Web Audio API names it:
//! <https://webidl.spec.whatwg.org/#idl-exceptions>, <https://dom.spec.whatwg.org/#domexception>.

use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Type,
    Range,
    NotSupported,
    InvalidState,
    IndexSize,
    InvalidAccess,
}

impl Kind {
    /// The name of the exception that scripts see.
    pub fn name(self) -> &'static str {
        match self {
            Self::Type => "TypeError",
            Self::Range => "RangeError",
            Self::NotSupported => "NotSupportedError",
            Self::InvalidState => "InvalidStateError",
            Self::IndexSize => "IndexSizeError",
            Self::InvalidAccess => "InvalidAccessError",
        }
    }
}

/// A failure of an operation, which scripts see as an exception of `kind`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fault {
    pub kind: Kind,
    pub message: &'static str,
}

impl Fault {
    pub const fn new(kind: Kind, message: &'static str) -> Self {
        Self { kind, message }
    }

    pub const fn range(message: &'static str) -> Self {
        Self::new(Kind::Range, message)
    }

    pub const fn not_supported(message: &'static str) -> Self {
        Self::new(Kind::NotSupported, message)
    }

    pub const fn invalid_state(message: &'static str) -> Self {
        Self::new(Kind::InvalidState, message)
    }

    pub const fn index_size(message: &'static str) -> Self {
        Self::new(Kind::IndexSize, message)
    }

    pub const fn invalid_access(message: &'static str) -> Self {
        Self::new(Kind::InvalidAccess, message)
    }
}

impl fmt::Display for Fault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.kind.name(), self.message)
    }
}

impl std::error::Error for Fault {}

pub type Result<T> = std::result::Result<T, Fault>;
