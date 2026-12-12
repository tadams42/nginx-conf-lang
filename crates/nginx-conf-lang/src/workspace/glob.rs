//! `include` globs, expanded the way nginx's `glob(3)` call does it (`tests/oracle/include.toml`):
//! a path with `*`, `?` or `[` in it is a pattern, any component may hold wildcards, a wildcard
//! never matches a leading `.`, and the matches are sorted in byte order.

use std::path::{Component, Path, PathBuf};

use super::fs::{FileSystem, Kind};

/// Whether nginx treats an `include` path as a glob (`ngx_conf_include`: any of `*?[`).
#[must_use]
pub fn is_glob(path: &str) -> bool { path.contains(['*', '?', '[']) }

/// What expanding a glob found.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Expansion {
    /// The matches, sorted in byte order.
    pub matches: Vec<PathBuf>,
    /// The directories listed on the way, or that would have been if they existed, so a file
    /// added to one can be noticed.
    pub listed:  Vec<PathBuf>,
}

/// The paths matching `pattern`, an absolute path.
#[must_use]
pub fn expand(fs: &dyn FileSystem, pattern: &Path) -> Expansion {
    let mut expansion = Expansion::default();
    let mut current = vec![PathBuf::new()];
    let components: Vec<Component<'_>> = pattern.components().collect();
    for (i, component) in components.iter().enumerate() {
        let last = i + 1 == components.len();
        let part = component.as_os_str().to_string_lossy();
        let mut next = Vec::new();
        for base in current {
            if !matches!(component, Component::Normal(_)) || !is_glob(&part) {
                let path = base.join(component);
                let wanted = if last { fs.kind(&path).is_some() } else { true };
                if wanted {
                    next.push(path);
                }
                continue;
            }
            expansion.listed.push(base.clone());
            let Ok(names) = fs.list(&base) else {
                continue;
            };
            for name in names {
                if matches(&part, &name) {
                    let path = base.join(&name);
                    if last || fs.kind(&path) == Some(Kind::Dir) {
                        next.push(path);
                    }
                }
            }
        }
        current = next;
    }
    current.sort_by(|a, b| {
        a.as_os_str()
            .as_encoded_bytes()
            .cmp(b.as_os_str().as_encoded_bytes())
    });
    expansion.matches = current;
    expansion
}

/// Whether `name` matches the glob component `pattern`, `fnmatch(3)` style: `*`, `?`, `[...]`
/// with ranges and `!` or `^` for negation, `\` escaping the next character. A wildcard doesn't
/// match a leading `.`.
#[must_use]
pub fn matches(pattern: &str, name: &str) -> bool {
    if name.starts_with('.') && !pattern.starts_with('.') && !pattern.starts_with("\\.") {
        return false;
    }
    let pattern: Vec<char> = pattern.chars().collect();
    let name: Vec<char> = name.chars().collect();
    match_from(&pattern, &name)
}

fn match_from(pattern: &[char], name: &[char]) -> bool {
    let Some((&first, rest)) = pattern.split_first() else {
        return name.is_empty();
    };
    match first {
        '*' => (0..=name.len()).any(|skip| match_from(rest, name.get(skip..).unwrap_or_default())),
        '?' => {
            name.split_first()
                .is_some_and(|(_, tail)| match_from(rest, tail))
        }
        '[' => {
            match class(rest) {
                Some((set, after)) => {
                    name.split_first()
                        .is_some_and(|(c, tail)| set.contains(*c) && match_from(after, tail))
                }
                // An unclosed `[` is itself.
                None => literal('[', rest, name),
            }
        }
        '\\' => {
            match rest.split_first() {
                Some((&escaped, after)) => literal(escaped, after, name),
                None => literal('\\', rest, name),
            }
        }
        c => literal(c, rest, name),
    }
}

fn literal(c: char, rest: &[char], name: &[char]) -> bool {
    name.split_first()
        .is_some_and(|(n, tail)| *n == c && match_from(rest, tail))
}

/// A bracket expression after its `[`.
struct Class {
    negated: bool,
    items:   Vec<(char, char)>,
}

impl Class {
    fn contains(&self, c: char) -> bool {
        self.items.iter().any(|(lo, hi)| (*lo..=*hi).contains(&c)) != self.negated
    }
}

/// The bracket expression at the start of `rest` (after `[`), and what follows its `]`.
fn class(rest: &[char]) -> Option<(Class, &[char])> {
    let (negated, mut i) = match rest.first() {
        Some('!' | '^') => (true, 1),
        _ => (false, 0),
    };
    let mut items = Vec::new();
    let start = i;
    loop {
        let c = *rest.get(i)?;
        if c == ']' && i > start {
            return Some((Class { negated, items }, rest.get(i + 1..).unwrap_or_default()));
        }
        if rest.get(i + 1) == Some(&'-') && rest.get(i + 2).is_some_and(|e| *e != ']') {
            let hi = *rest.get(i + 2)?;
            items.push((c, hi));
            i += 3;
        } else {
            items.push((c, c));
            i += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::fs::MemoryFs;
    use super::*;

    #[test]
    fn components() {
        assert!(matches("*.conf", "a.conf"));
        assert!(!matches("*.conf", ".a.conf"));
        assert!(matches(".*", ".a"));
        assert!(matches("?.conf", "a.conf"));
        assert!(!matches("?.conf", "ab.conf"));
        assert!(matches("[ab].conf", "b.conf"));
        assert!(!matches("[ab].conf", "c.conf"));
        assert!(matches("[!ab].conf", "c.conf"));
        assert!(matches("[a-c]", "b"));
        assert!(matches("[]]", "]"));
        assert!(matches("[a-]", "-"));
        assert!(matches("a[", "a["));
        assert!(matches("\\*", "*"));
        assert!(!matches("\\*", "a"));
        assert!(matches("*", ""));
    }

    #[test]
    fn expansion_sorts_in_byte_order_and_crosses_directories() {
        let mut fs = MemoryFs::new();
        fs.file("/p/conf.d/a.conf", "")
            .file("/p/conf.d/B.conf", "")
            .file("/p/conf.d/.h.conf", "")
            .file("/p/conf.d/x.txt", "")
            .file("/p/sites-b/x.conf", "")
            .file("/p/sites-a/x.conf", "")
            .file("/p/sites-file", "");
        let found = expand(&fs, Path::new("/p/conf.d/*.conf"));
        assert_eq!(
            found.matches,
            [Path::new("/p/conf.d/B.conf"), Path::new("/p/conf.d/a.conf")]
        );
        assert_eq!(found.listed, [Path::new("/p/conf.d")]);
        let found = expand(&fs, Path::new("/p/sites-*/*.conf"));
        assert_eq!(
            found.matches,
            [
                Path::new("/p/sites-a/x.conf"),
                Path::new("/p/sites-b/x.conf")
            ]
        );
        assert_eq!(
            found.listed,
            [
                Path::new("/p"),
                Path::new("/p/sites-a"),
                Path::new("/p/sites-b")
            ]
        );
        assert!(expand(&fs, Path::new("/p/none/*.conf")).matches.is_empty());
        assert!(
            expand(&fs, Path::new("/p/conf.d/*.nope"))
                .matches
                .is_empty()
        );
    }
}
