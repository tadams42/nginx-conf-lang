//! Analysis on top of the syntax tree and the directive database.
//!
//! So far only what a single file tells: [`context`] works out which directives may appear where,
//! for completion and hover before the workspace model (`workspace-model.md`) knows how a file is
//! included. [`cursor`] finds what a request points at, [`args`] what argument words are, and
//! [`availability`] which directives the target nginx and the enabled modules offer.

pub mod args;
pub mod availability;
pub mod context;
pub mod cursor;
