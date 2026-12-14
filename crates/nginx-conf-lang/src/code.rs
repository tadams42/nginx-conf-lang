//! The diagnostic codes reported today (`language-server.md`, "Diagnostics catalogue"), each with
//! its default severity: the one list the checks, the include graph, suppression comments and the
//! front ends share.
//!
//! Settings and `allow(...)` comments name codes as strings, since they may name a code of a later
//! milestone: [`Code::from_name`] tells which of them are reported.

use std::fmt;

use crate::settings::Severity;

/// A diagnostic code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Code {
    Syntax,
    Bom,
    IncludeNotFound,
    IncludeCycle,
    RootUnmapped,
    MappingAssumed,
    ContextPragma,
    ContextPragmaIgnored,
    UnknownDirective,
    PlusOnly,
    WrongContext,
    BlockShape,
    Arity,
    Duplicate,
    InvalidValue,
    UnknownVariable,
    UnknownNamedLocation,
    UnusedSuppression,
}

impl Code {
    /// Every code, in catalogue order.
    pub const ALL: [Self; 18] = [
        Self::Syntax,
        Self::Bom,
        Self::IncludeNotFound,
        Self::IncludeCycle,
        Self::RootUnmapped,
        Self::MappingAssumed,
        Self::ContextPragma,
        Self::ContextPragmaIgnored,
        Self::UnknownDirective,
        Self::PlusOnly,
        Self::WrongContext,
        Self::BlockShape,
        Self::Arity,
        Self::Duplicate,
        Self::InvalidValue,
        Self::UnknownVariable,
        Self::UnknownNamedLocation,
        Self::UnusedSuppression,
    ];

    /// The code as the editor shows it and settings name it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Syntax => "syntax",
            Self::Bom => "bom",
            Self::IncludeNotFound => "include-not-found",
            Self::IncludeCycle => "include-cycle",
            Self::RootUnmapped => "root-unmapped",
            Self::MappingAssumed => "mapping-assumed",
            Self::ContextPragma => "context-pragma",
            Self::ContextPragmaIgnored => "context-pragma-ignored",
            Self::UnknownDirective => "unknown-directive",
            Self::PlusOnly => "plus-only",
            Self::WrongContext => "wrong-context",
            Self::BlockShape => "block-shape",
            Self::Arity => "arity",
            Self::Duplicate => "duplicate",
            Self::InvalidValue => "invalid-value",
            Self::UnknownVariable => "unknown-variable",
            Self::UnknownNamedLocation => "unknown-named-location",
            Self::UnusedSuppression => "unused-suppression",
        }
    }

    /// The code named `name`, if it is reported today.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.name() == name)
    }

    /// The severity it has unless the settings choose another.
    #[must_use]
    pub const fn severity(self) -> Severity {
        match self {
            Self::Syntax
            | Self::Bom
            | Self::IncludeCycle
            | Self::ContextPragma
            | Self::UnknownDirective
            | Self::WrongContext
            | Self::BlockShape
            | Self::Arity
            | Self::Duplicate
            | Self::InvalidValue
            | Self::UnknownVariable => Severity::Error,
            Self::IncludeNotFound | Self::PlusOnly | Self::UnknownNamedLocation => {
                Severity::Warning
            }
            Self::RootUnmapped | Self::MappingAssumed => Severity::Info,
            Self::ContextPragmaIgnored | Self::UnusedSuppression => Severity::Hint,
        }
    }
}

impl fmt::Display for Code {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str(self.name()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_round_trip() {
        for code in Code::ALL {
            assert_eq!(Code::from_name(code.name()), Some(code));
        }
        assert_eq!(Code::from_name("if-in-location"), None);
    }
}
