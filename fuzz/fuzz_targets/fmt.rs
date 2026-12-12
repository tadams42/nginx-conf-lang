//! Formats arbitrary text with options drawn from its first two bytes. Fails on a panic, a refused
//! format of input without syntax errors (the safety net found a formatter bug), output that
//! doesn't format to itself, or output with syntax errors.
#![no_main]

use libfuzzer_sys::fuzz_target;
use nginx_conf_lang::fmt::{IndentStyle, Options, format};
use nginx_conf_lang::syntax::parse;

/// Options in the ranges the settings accept, from two bytes.
fn options(style: u8, width: u8) -> Options {
    let indent_widths = Options::INDENT_WIDTHS;
    let line_widths = Options::LINE_WIDTHS;
    Options {
        indent_style: if style & 1 == 0 {
            IndentStyle::Space
        } else {
            IndentStyle::Tab
        },
        indent_width: indent_widths.start()
            + usize::from(style >> 1) % (indent_widths.end() - indent_widths.start() + 1),
        line_width:   line_widths.start()
            + usize::from(width) * (line_widths.end() - line_widths.start()) / 255,
    }
}

fuzz_target!(|data: &[u8]| {
    let [style, width, rest @ ..] = data else {
        return;
    };
    let Ok(input) = std::str::from_utf8(rest) else {
        return;
    };
    let options = options(*style, *width);
    if !parse(input).errors().is_empty() {
        assert!(format(input, &options).is_err());
        return;
    }
    let output = format(input, &options).unwrap();
    assert!(parse(&output).errors().is_empty());
    assert_eq!(format(&output, &options).unwrap(), output);
});
