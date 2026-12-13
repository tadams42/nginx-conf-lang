//! Lexes and parses arbitrary text. Fails on a panic, a stack overflow, a tree that doesn't hold
//! the input byte for byte, or an error range outside the input.
#![no_main]

use libfuzzer_sys::fuzz_target;
use nginx_conf_lang::syntax::{lex, parse};

fuzz_target!(|data: &[u8]| {
    let Ok(input) = std::str::from_utf8(data) else {
        return;
    };
    let lexed = lex(input);
    let joined: String = lexed.tokens.iter().map(|token| token.text(input)).collect();
    assert_eq!(joined, input);

    let parse = parse(input);
    assert_eq!(parse.syntax().to_string(), input);
    for error in parse.errors() {
        let hint = error.hint.as_ref().map(|hint| hint.range.clone());
        for range in std::iter::once(error.range.clone()).chain(hint) {
            assert!(range.start <= range.end && range.end <= input.len());
            assert!(input.is_char_boundary(range.start) && input.is_char_boundary(range.end));
        }
        if let Some(insert) = &error.insert {
            assert!(input.is_char_boundary(insert.offset));
        }
    }
});
