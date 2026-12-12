//! Analysis on top of the syntax tree and the directive database.
//!
//! So far only what a single file tells: [`context`] works out which directives may appear where,
//! for completion and hover before the workspace model (`workspace-model.md`) knows how a file is
//! included.

pub mod context;
