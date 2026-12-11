//! Lexer (and, from S3 on, parser and tree) for nginx configuration files. Design: `syntax.md`.

mod kind;
mod lexer;

pub use kind::SyntaxKind;
pub use lexer::{LexError, Lexed, Token, lex};
