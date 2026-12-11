//! Formats arbitrary text. Fails on a panic, a refused format of input without syntax errors (the
//! safety net found a formatter bug), output that doesn't format to itself, or output with
//! syntax errors.
#![no_main]

use libfuzzer_sys::fuzz_target;
use nginx_conf_lang::fmt::format;
use nginx_conf_lang::syntax::parse;

fuzz_target!(|data: &[u8]| {
    let Ok(input) = std::str::from_utf8(data) else {
        return;
    };
    if !parse(input).errors().is_empty() {
        assert!(format(input).is_err());
        return;
    }
    let output = format(input).unwrap();
    assert!(parse(&output).errors().is_empty());
    assert_eq!(format(&output).unwrap(), output);
});
