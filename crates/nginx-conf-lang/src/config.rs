//! What the whole configuration of a root tells, every `include` followed: the resolved
//! configuration ([`tree::ConfigTree`]), its names ([`symbols`]) and its correctness checks
//! ([`check`]), and the diagnostics of a file put together from all of it ([`checked`],
//! [`diagnostics`]).
//!
//! This sits on top of the workspace model, which says which files a root includes and where,
//! and of `analysis`, which says what a single file tells.

pub mod check;
pub mod checked;
pub mod diagnostics;
pub mod symbols;
pub mod tree;
