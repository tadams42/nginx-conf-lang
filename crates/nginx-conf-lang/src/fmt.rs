//! The formatter. Design: `formatter.md`, whose rule numbers the code refers to.
//!
//! [`format()`] has three [`Options`]: what an indentation level is made of, how wide it is, and the
//! line width (A76). Every other choice is fixed, so any two installations of the same version
//! format the same input with the same options the same way. It refuses input with syntax errors,
//! and before returning it checks its own output against the input (the safety net), so a
//! formatter bug costs a refused format, never a changed configuration.

mod check;
mod comment;
pub(crate) use comment::control;
mod layout;

use std::fmt;
use std::ops::RangeInclusive;

use schemars::JsonSchema;
use serde::Deserialize;
use unicode_width::UnicodeWidthStr;

use crate::syntax::{SyntaxError, parse};

/// What one level of indentation is made of.
// The doc comments are the descriptions in the schemas of the settings file.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum IndentStyle {
    /// Spaces per level, as many as the indent width.
    #[default]
    Space,
    /// A tab per level. It counts as the indent width in columns, so a line's width doesn't depend
    /// on how wide an editor shows a tab.
    Tab,
}

/// The formatter's options (`formatter.md`, A76). [`Options::default()`] is 4 spaces and 100
/// columns.
///
/// The settings and the command line accept only [`Options::INDENT_WIDTHS`] and
/// [`Options::LINE_WIDTHS`], the ranges the tests cover. [`format()`] takes any value and stays
/// safe, since the safety net checks every output, but outside those ranges the result is untested.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Options {
    pub indent_style: IndentStyle,
    /// Spaces per level, or the columns a tab counts as (rule 14).
    pub indent_width: usize,
    /// The width directives are wrapped to and comments reflowed to, in display columns.
    pub line_width:   usize,
}

impl Options {
    /// The indentation widths the settings accept.
    pub const INDENT_WIDTHS: RangeInclusive<usize> = 1..=8;
    /// The line widths the settings accept.
    pub const LINE_WIDTHS: RangeInclusive<usize> = 40..=320;

    /// The indentation of `level` block levels.
    fn indentation(&self, level: usize) -> String {
        match self.indent_style {
            IndentStyle::Space => " ".repeat(level * self.indent_width),
            IndentStyle::Tab => "\t".repeat(level),
        }
    }

    /// The columns `level` block levels take (rule 14, D54).
    const fn columns(&self, level: usize) -> usize { level * self.indent_width }
}

impl Default for Options {
    fn default() -> Self {
        Self {
            indent_style: IndentStyle::Space,
            indent_width: 4,
            line_width:   100,
        }
    }
}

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
/// use nginx_conf_lang::fmt::{IndentStyle, Options, format};
///
/// let input = "http { sendfile on;   keepalive_timeout 65; }";
/// assert_eq!(
///     format(input, &Options::default()).unwrap(),
///     "http {\n    sendfile          on;\n    keepalive_timeout 65;\n}\n"
/// );
/// let tabs = Options {
///     indent_style: IndentStyle::Tab,
///     ..Options::default()
/// };
/// assert_eq!(format("events { }", &tabs).unwrap(), "events {}\n");
/// assert_eq!(format("a { b c; }", &tabs).unwrap(), "a {\n\tb c;\n}\n");
/// ```
///
/// # Errors
///
/// [`FormatError::Syntax`] if the input has syntax errors, [`FormatError::Internal`] if the
/// output would not hold the same tokens and comment words as the input.
pub fn format(input: &str, options: &Options) -> Result<String, FormatError> {
    let parse = parse(input);
    if !parse.errors().is_empty() {
        return Err(FormatError::Syntax(parse.errors().to_vec()));
    }
    let output = layout::format_tree(input, &parse.syntax(), options);
    check::equivalent(input, &output)?;
    Ok(output)
}
