//! What the whole configuration of a root tells, every `include` followed: the resolved
//! configuration ([`tree::ConfigTree`]) and its correctness checks ([`check`]).
//!
//! This sits on top of the workspace model, which says which files a root includes and where,
//! and of `analysis`, which says what a single file tells.

pub mod check;
pub mod diagnostics;
pub mod tree;
