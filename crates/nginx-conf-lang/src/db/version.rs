//! Release versions, of nginx or of a separately distributed package.

use std::fmt;
use std::str::FromStr;

/// A release version such as `1.27.3`. A missing part is zero, so `1.26` is `1.26.0`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Version {
    pub major: u16,
    pub minor: u16,
    pub patch: u16,
}

impl Version {
    #[must_use]
    pub const fn new(major: u16, minor: u16, patch: u16) -> Self {
        Self {
            major,
            minor,
            patch,
        }
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// The text is not one to three dot-separated numbers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BadVersion(pub String);

impl fmt::Display for BadVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "not a version: {:?}", self.0)
    }
}

impl std::error::Error for BadVersion {}

impl FromStr for Version {
    type Err = BadVersion;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let bad = || BadVersion(s.to_owned());
        let mut parts = [0_u16; 3];
        for (count, part) in s.split('.').enumerate() {
            let slot = parts.get_mut(count).ok_or_else(bad)?;
            if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
                return Err(bad());
            }
            *slot = part.parse().map_err(|_overflow| bad())?;
        }
        let [major, minor, patch] = parts;
        Ok(Self::new(major, minor, patch))
    }
}

impl<'de> serde::Deserialize<'de> for Version {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_str(VersionVisitor)
    }
}

/// Parses inside `visit_str`, so a deserializer that tracks positions (`jsonc-parser`) puts the
/// error on the string itself.
struct VersionVisitor;

impl serde::de::Visitor<'_> for VersionVisitor {
    type Value = Version;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a version such as \"1.26\"")
    }

    fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Version, E> {
        v.parse().map_err(E::custom)
    }
}

/// A string of one to three dot-separated numbers, in a settings schema.
impl schemars::JsonSchema for Version {
    fn schema_name() -> std::borrow::Cow<'static, str> { "Version".into() }

    fn inline_schema() -> bool { true }

    fn json_schema(_generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({
            "type": "string",
            "pattern": "^[0-9]+(\\.[0-9]+){0,2}$",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_orders() {
        let v = |s: &str| s.parse::<Version>();
        assert_eq!(v("1.27.3"), Ok(Version::new(1, 27, 3)));
        assert_eq!(v("1.26"), Ok(Version::new(1, 26, 0)));
        assert_eq!(v("0.7.65").map(|v| v.to_string()), Ok("0.7.65".to_owned()));
        assert!(v("1.9.10").ok() > v("1.9.9").ok());
        for bad in ["", "1.", "1..2", "1.2.3.4", "v1.2", "1.2a", "99999"] {
            assert!(v(bad).is_err(), "{bad:?}");
        }
    }
}
