//! The parameters of a directive's syntax line as nginx.org writes it (`gzip_types mime-type ...;`,
//! `location [ = | ~ | ~* | ^~ ] uri { ... }`), for signature help.
//!
//! A parameter is a word after the name, with alternatives joined by ` | ` and a bracketed group
//! that spans words (`[ = | ~ ]`) kept as one; a lone `...` repeats the parameter before it. The
//! `;` or `{ ... }` at the end is no parameter.

use std::ops::Range;

/// A syntax line split into parameters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signature {
    /// The bytes of each parameter in the line.
    pub parameters: Vec<Range<usize>>,
    /// Whether the last parameter repeats (`...`), so it takes every argument after it.
    pub repeats:    bool,
}

impl Signature {
    /// The parameters of the syntax line `line`.
    #[must_use]
    pub fn of(line: &str) -> Self {
        let body = line
            .strip_suffix("{ ... }")
            .or_else(|| line.strip_suffix(';'))
            .unwrap_or(line)
            .trim_end();
        let mut parameters: Vec<Range<usize>> = Vec::new();
        let mut depth = 0_usize;
        let mut after_bar = false;
        for word in words(body).into_iter().skip(1) {
            let text = &body[word.clone()];
            // Inside a bracketed group, on either side of ` | `, and a lone `...`: the same one.
            let continues = depth > 0 || after_bar || text == "|" || text == "...";
            match parameters.last_mut() {
                Some(last) if continues => last.end = word.end,
                _ => parameters.push(word.clone()),
            }
            for c in text.chars() {
                match c {
                    '[' => depth += 1,
                    ']' => depth = depth.saturating_sub(1),
                    _ => {}
                }
            }
            after_bar = text == "|";
        }
        let repeats = parameters
            .last()
            .is_some_and(|last| body[last.clone()].ends_with("..."));
        Self {
            parameters,
            repeats,
        }
    }

    /// The parameter the argument at `index` (from 0) fills: past the last, the last if it repeats.
    #[must_use]
    pub fn active(&self, index: usize) -> Option<usize> {
        let count = self.parameters.len();
        if index < count {
            Some(index)
        } else if self.repeats {
            count.checked_sub(1)
        } else {
            None
        }
    }
}

/// The bytes of each run of non-space characters in `text`.
fn words(text: &str) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut start = None;
    for (i, c) in text.char_indices() {
        match (c.is_whitespace(), start) {
            (true, Some(s)) => {
                out.push(s..i);
                start = None;
            }
            (false, None) => start = Some(i),
            _ => {}
        }
    }
    if let Some(s) = start {
        out.push(s..text.len());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params(line: &str) -> (Vec<&str>, bool) {
        let signature = Signature::of(line);
        let words = signature
            .parameters
            .iter()
            .map(|r| &line[r.clone()])
            .collect();
        (words, signature.repeats)
    }

    #[test]
    fn parameters_of_syntax_lines() {
        assert_eq!(params("absolute_redirect on | off;"), (vec!["on | off"], false));
        assert_eq!(params("gzip_types mime-type ...;"), (vec!["mime-type ..."], true));
        assert_eq!(
            params("location [ = | ~ | ~* | ^~ ] uri { ... }"),
            (vec!["[ = | ~ | ~* | ^~ ]", "uri"], false)
        );
        assert_eq!(params("server { ... }"), (vec![], false));
        assert_eq!(params("if (condition) { ... }"), (vec!["(condition)"], false));
        assert_eq!(params("return code [text];"), (vec!["code", "[text]"], false));
        assert_eq!(
            params("error_page code ... [=[response]] uri;"),
            (vec!["code ...", "[=[response]]", "uri"], false)
        );
        assert_eq!(
            params("listen port [http2 | quic] [so_keepalive=on|off|[keepidle]:[keepcnt]];"),
            (
                vec![
                    "port",
                    "[http2 | quic]",
                    "[so_keepalive=on|off|[keepidle]:[keepcnt]]"
                ],
                false
            )
        );
    }

    #[test]
    fn the_active_parameter() {
        let types = Signature::of("gzip_types mime-type ...;");
        assert_eq!((types.active(0), types.active(3)), (Some(0), Some(0)));
        let ret = Signature::of("return code [text];");
        assert_eq!((ret.active(1), ret.active(2)), (Some(1), None));
        assert_eq!(Signature::of("server { ... }").active(0), None);
    }
}
