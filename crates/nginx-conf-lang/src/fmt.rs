//! The formatter. Design: `formatter.md`, whose rule numbers the code refers to.
//!
//! [`format()`] has no options: indentation, line width and every other choice are fixed, so any
//! two installations of the same version format the same input the same way. It refuses input with
//! syntax errors, and before returning it checks its own output against the input (the safety
//! net), so a formatter bug costs a refused format, never a changed configuration.

mod check;
mod comment;
mod layout;

use std::fmt;

use unicode_width::UnicodeWidthStr;

use crate::syntax::{SyntaxError, parse};

/// Columns per block level (rule 1, A5).
pub const INDENT: usize = 2;
/// The line width directives are wrapped to, in display columns (rule 14, A4).
pub const WIDTH: usize = 100;

/// The display width of `text` in columns (rule 14).
fn width(text: &str) -> usize { text.width() }

/// Why [`format()`] returned no output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FormatError {
    /// The input has syntax errors, all of them listed in input order. Formatting half-broken
    /// input would mean guessing at its structure.
    Syntax(Vec<SyntaxError>),
    /// The formatted output failed the safety net: it doesn't hold the input's tokens and comment
    /// words. This is a formatter bug. The message describes the first difference.
    Internal(String),
}

impl fmt::Display for FormatError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Syntax(errors) => {
                let first = errors.first().map_or("", |error| error.message.as_str());
                write!(f, "syntax error: {first}")?;
                if errors.len() > 1 {
                    write!(f, " (and {} more)", errors.len() - 1)?;
                }
                Ok(())
            }
            Self::Internal(message) => write!(f, "formatter bug, input left unchanged: {message}"),
        }
    }
}

impl std::error::Error for FormatError {}

/// Formats a whole configuration file.
///
/// ```
/// use nginx_conf_lang::fmt::format;
///
/// let input = "http { sendfile on;   keepalive_timeout 65; }";
/// assert_eq!(
///     format(input).unwrap(),
///     "http {\n  sendfile          on;\n  keepalive_timeout 65;\n}\n"
/// );
/// ```
///
/// # Errors
///
/// [`FormatError::Syntax`] if the input has syntax errors, [`FormatError::Internal`] if the
/// output would not hold the same tokens and comment words as the input.
pub fn format(input: &str) -> Result<String, FormatError> {
    let parse = parse(input);
    if !parse.errors().is_empty() {
        return Err(FormatError::Syntax(parse.errors().to_vec()));
    }
    let output = layout::format_tree(input, &parse.syntax());
    check::equivalent(input, &output)?;
    Ok(output)
}
