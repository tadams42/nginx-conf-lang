//! Lexer, parser and lossless tree for nginx configuration files. Design: `syntax.md`.
//!
//! [`parse`] turns text into a [`rowan`] tree that holds every byte of the input, and
//! [`ast`] gives typed access to it. [`lex`] is the tokeniser underneath.

pub mod ast;
mod kind;
mod lexer;
mod parser;

pub use kind::{NginxLanguage, SyntaxElement, SyntaxKind, SyntaxNode, SyntaxToken};
pub use lexer::{Hint, Insert, Lexed, SyntaxError, Token, lex};
pub use parser::{MAX_NESTING, Parse, parse};
pub use rowan::{NodeOrToken, TextRange, TextSize};
