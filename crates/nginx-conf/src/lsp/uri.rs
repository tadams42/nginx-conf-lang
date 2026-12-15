//! `file:` URIs and local paths. The editor's URIs are kept as they are wherever possible (see
//! `project`), so these convert only where a path is all there is.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use lsp_types::Uri;

/// `uri` ending in `/`.
pub fn dir_uri(uri: &str) -> String {
    if uri.ends_with('/') {
        uri.to_owned()
    } else {
        format!("{uri}/")
    }
}

/// The directory holding `uri`, ending in `/`: `file:///etc/` for `file:///etc/nginx/` or
/// `file:///etc/nginx.conf`. `None` past the root.
pub fn parent_uri(uri: &str) -> Option<&str> {
    let trimmed = uri.strip_suffix('/').unwrap_or(uri);
    let slash = trimmed.rfind('/')?;
    (slash >= "file://".len()).then(|| &uri[..=slash])
}

/// The local path of a `file:` URI, `None` for any other URI or a path that isn't UTF-8.
pub fn uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let (authority, path) = rest.split_at(rest.find('/')?);
    if !(authority.is_empty() || authority.eq_ignore_ascii_case("localhost")) {
        return None;
    }
    let path = path.split(['?', '#']).next()?;
    let decoded = String::from_utf8(percent_decode(path)?).ok()?;
    if cfg!(windows) {
        // `/c:/x` is `c:\x`.
        let drive = decoded
            .strip_prefix('/')
            .filter(|p| p.get(1..2) == Some(":"));
        return Some(PathBuf::from(drive.unwrap_or(&decoded).replace('/', "\\")));
    }
    Some(PathBuf::from(decoded))
}

/// The `file:` URI of an absolute path, every byte but unreserved ones and `/` percent-encoded.
pub fn path_to_uri(path: &Path) -> Option<Uri> {
    let text = path.to_str()?;
    let text = if cfg!(windows) {
        format!("/{}", text.replace('\\', "/"))
    } else {
        text.to_owned()
    };
    format!("file://{}", encode(&text)).parse().ok()
}

/// The URI of `relative`, a relative path, in the directory whose URI is `dir` (ending in `/`):
/// the editor's spelling of `dir` kept, the rest encoded as [`path_to_uri`] encodes it.
pub fn join_uri(dir: &str, relative: &Path) -> Option<String> {
    let text = relative.to_str()?;
    let text = if cfg!(windows) {
        text.replace('\\', "/")
    } else {
        text.to_owned()
    };
    Some(format!("{dir}{}", encode(&text)))
}

/// `text` with every byte but unreserved ones and `/` (and a drive's `:` on Windows)
/// percent-encoded.
fn encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric()
            || b"-._~/".contains(&byte)
            || (cfg!(windows) && byte == b':')
        {
            out.push(char::from(byte));
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

/// `%XX` escapes decoded; `None` for a broken one.
fn percent_decode(text: &str) -> Option<Vec<u8>> {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let Some((&byte, tail)) = rest.split_first() {
        if byte == b'%' {
            let hex = std::str::from_utf8(tail.get(..2)?).ok()?;
            bytes.push(u8::from_str_radix(hex, 16).ok()?);
            rest = tail.get(2..)?;
        } else {
            bytes.push(byte);
            rest = tail;
        }
    }
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uris_and_paths() {
        assert_eq!(
            uri_to_path("file:///etc/nginx/a%20b.conf"),
            Some(PathBuf::from("/etc/nginx/a b.conf"))
        );
        assert_eq!(uri_to_path("file://localhost/etc/x"), Some(PathBuf::from("/etc/x")));
        assert_eq!(uri_to_path("untitled:Untitled-1"), None);
        assert_eq!(uri_to_path("file://server/share/x"), None);
        assert_eq!(uri_to_path("file:///bad%zz"), None);
        let path = Path::new("/etc/nginx/a b%.conf");
        let uri = path_to_uri(path).unwrap();
        assert_eq!(uri.as_str(), "file:///etc/nginx/a%20b%25.conf");
        assert_eq!(uri_to_path(uri.as_str()).as_deref(), Some(path));
        assert_eq!(parent_uri("file:///etc/nginx/x.conf"), Some("file:///etc/nginx/"));
        assert_eq!(parent_uri("file:///etc/nginx/"), Some("file:///etc/"));
        assert_eq!(parent_uri("file:///etc/"), Some("file:///"));
        assert_eq!(parent_uri("file:///"), None);
        assert_eq!(dir_uri("file:///w"), "file:///w/");
    }
}
