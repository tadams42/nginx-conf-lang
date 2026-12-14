//! `nginx-conf-lang.json`: JSON with comments and trailing commas, keys in camelCase.

use jsonc_parser::ast::{Object, Value};
use jsonc_parser::common::Ranged as _;
use jsonc_parser::{CollectOptions, ParseOptions};

use super::{Format, Problem, Settings, check_key, error, holds_settings};

/// JSON with comments and trailing commas, nothing else.
fn options() -> ParseOptions {
    ParseOptions {
        allow_comments:                    true,
        allow_trailing_commas:             true,
        allow_loose_object_property_names: false,
        allow_missing_commas:              false,
        allow_single_quoted_strings:       false,
        allow_hexadecimal_numbers:         false,
        allow_unary_plus_numbers:          false,
        allow_bare_decimal_point_numbers:  false,
        allow_non_finite_numbers:          false,
        allow_extended_string_escapes:     false,
    }
}

/// The settings in `text`, with warnings about its keys, or the error that makes it be ignored.
pub(super) fn read(text: &str) -> Result<(Settings, Vec<Problem>), Problem> {
    let parse_error = |e: &jsonc_parser::errors::ParseError| {
        let range = e.range();
        error(range.start..range.end, e.kind().to_string())
    };
    let options = options();
    let ast = jsonc_parser::parse_to_ast(text, &CollectOptions::default(), &options)
        .map_err(|e| parse_error(&e))?;
    let Some(root) = ast.value else {
        return Ok((Settings::default(), Vec::new()));
    };
    let settings: Settings =
        jsonc_parser::parse_to_serde_value(text, &options).map_err(|e| parse_error(&e))?;
    let mut problems = Vec::new();
    if let Value::Object(object) = &root {
        check_keys(object, "", &mut problems);
    }
    Ok((settings, problems))
}

/// Checks the keys of `object`, at path `at` in the JSON spelling, and of the objects in it.
fn check_keys(object: &Object<'_>, at: &str, problems: &mut Vec<Problem>) {
    for prop in &object.properties {
        // `null` sets nothing, so it ignores nothing.
        if matches!(prop.value, Value::NullKeyword(_)) {
            continue;
        }
        let range = prop.name.range();
        let setting =
            check_key(Format::Json, at, prop.name.as_str(), range.start..range.end, problems);
        if let (Some(setting), Value::Object(inner)) = (setting, &prop.value)
            && at.is_empty()
            && holds_settings(setting)
        {
            check_keys(inner, setting, problems);
        }
    }
}
