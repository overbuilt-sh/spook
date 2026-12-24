//! What a page means to those who do not see it: a tree of roles, names, states
//! and values, as screen readers and other tools read it.
//!
//! Nothing here is worked out before something asks for it. The tree of a
//! document is made of plain messages, first all of it and then what changed, so
//! that it can go to another process.
//!
//! References: <https://w3c.github.io/aria/>, <https://w3c.github.io/accname/>,
//! <https://w3c.github.io/html-aam/>, <https://w3c.github.io/svg-aam/>

mod descriptions;
mod names;
mod native;
mod places;
mod reader;
mod role;
mod states;
mod tree;

pub use places::{Line, Shown, Spot, Way, source_of};
pub use reader::{Host, Reader, Source};
pub use role::{Naming, Role};
pub use states::{Mark, Range, State, States};
pub use tree::{Details, Id, Node, Steady, Tree, Update};
