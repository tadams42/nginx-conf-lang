//! `nginx-conf-lang.toml`: keys in kebab-case.
//!
//! The document is parsed into a tree that keeps the position of every key and value. Each
//! setting's key is renamed to the JSON spelling in place, and the settings are then read from
//! that tree, so a type error still lands on the value that has it.

use std::borrow::Cow;
use std::mem;

use serde::Deserialize as _;
use toml::Spanned;
use toml::de::{DeTable, DeValue, Deserializer};

use super::{Format, Problem, Settings, check_key, error, holds_settings};

/// The settings in `text`, with warnings about its keys, or the error that makes it be ignored.
pub(super) fn read(text: &str) -> Result<(Settings, Vec<Problem>), Problem> {
    let mut root = DeTable::parse(text).map_err(|e| to_problem(&e, text))?;
    let mut problems = Vec::new();
    rename(root.get_mut(), "", &mut problems);
    let settings =
        Settings::deserialize(Deserializer::from(root)).map_err(|e| to_problem(&e, text))?;
    Ok((settings, problems))
}

/// Renames the keys of `table`, at path `at` in the JSON spelling, and of the tables in it, to
/// the JSON spelling. Every other key is dropped: serde would ignore it anyway, and a key left
/// in the TOML spelling could match no setting by accident.
fn rename(table: &mut DeTable<'_>, at: &str, problems: &mut Vec<Problem>) {
    for (key, mut value) in mem::take(table) {
        let range = key.span();
        let Some(setting) = check_key(Format::Toml, at, key.get_ref(), range.clone(), problems)
        else {
            continue;
        };
        if let (true, DeValue::Table(inner)) =
            (at.is_empty() && holds_settings(setting), value.get_mut())
        {
            rename(inner, setting, problems);
        }
        table.insert(Spanned::new(range, Cow::Borrowed(setting)), value);
    }
}

fn to_problem(e: &toml::de::Error, text: &str) -> Problem {
    error(e.span().unwrap_or(0..text.len()), e.message().to_owned())
}
