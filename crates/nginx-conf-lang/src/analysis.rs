//! Analysis on top of the syntax tree and the directive database.
//!
//! What a single file tells: [`context`] works out which directives may appear where, given the
//! top level the workspace model (`crate::workspace`) found, and infers that top level for a file
//! no root includes. [`cursor`] finds what a request points at, [`args`] what argument words are,
//! [`signature`] what the parameters of a syntax line are, and [`availability`] which directives
//! the target nginx and the enabled modules offer.

pub mod args;
pub mod availability;
pub mod context;
pub mod cursor;
pub mod signature;
pub mod suppress;
pub mod symbols;
