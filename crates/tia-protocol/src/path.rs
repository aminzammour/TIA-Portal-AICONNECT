//! Stable object paths (`docs/worker-protocol.md` §4).
//!
//! A path is a non-empty list of non-empty segments joined by `/`. Inside a segment a literal `/`
//! is written `\/` and a literal `\` is written `\\`; any other use of `\` is an error.

use std::borrow::Cow;
use std::fmt;
use std::str::FromStr;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Root segment of the project object.
pub const ROOT_PROJECT: &str = "Project";
/// Root segment of the hardware tree.
pub const ROOT_DEVICES: &str = "Devices";
/// Root segment of subnets / IO systems.
pub const ROOT_NETWORKS: &str = "Networks";

/// Parsed object path.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ObjectPath {
    segments: Vec<String>,
}

/// What the first segment of a path designates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RootKind {
    Project,
    Devices,
    Networks,
    /// Any other first segment is the name of a PLC software.
    Plc(String),
}

/// Why a path could not be parsed or built.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PathError {
    #[error("path is empty")]
    Empty,
    #[error("path has an empty segment at index {index}")]
    EmptySegment { index: usize },
    #[error("path ends with an unescaped backslash")]
    TrailingBackslash,
    #[error("invalid escape `\\{ch}` at byte {pos} (only `\\/` and `\\\\` are allowed)")]
    InvalidEscape { ch: char, pos: usize },
}

impl PathError {
    /// All path errors are caller input errors.
    pub const fn error_code(&self) -> crate::ErrorCode {
        crate::ErrorCode::ValidationFailed
    }
}

/// Escape one raw segment name.
pub fn escape_segment(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for c in raw.chars() {
        if c == '\\' || c == '/' {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

impl ObjectPath {
    /// Parse an escaped path string.
    pub fn parse(s: &str) -> Result<Self, PathError> {
        if s.is_empty() {
            return Err(PathError::Empty);
        }
        let mut segments = Vec::new();
        let mut cur = String::new();
        let mut chars = s.char_indices();
        while let Some((pos, c)) = chars.next() {
            match c {
                '\\' => match chars.next() {
                    Some((_, e @ ('\\' | '/'))) => cur.push(e),
                    Some((_, ch)) => return Err(PathError::InvalidEscape { ch, pos }),
                    None => return Err(PathError::TrailingBackslash),
                },
                '/' => {
                    if cur.is_empty() {
                        return Err(PathError::EmptySegment {
                            index: segments.len(),
                        });
                    }
                    segments.push(std::mem::take(&mut cur));
                }
                c => cur.push(c),
            }
        }
        if cur.is_empty() {
            return Err(PathError::EmptySegment {
                index: segments.len(),
            });
        }
        segments.push(cur);
        Ok(ObjectPath { segments })
    }

    /// Build from raw (unescaped) segment names.
    pub fn from_segments<I, S>(segments: I) -> Result<Self, PathError>
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let segments: Vec<String> = segments.into_iter().map(Into::into).collect();
        if segments.is_empty() {
            return Err(PathError::Empty);
        }
        if let Some(index) = segments.iter().position(String::is_empty) {
            return Err(PathError::EmptySegment { index });
        }
        Ok(ObjectPath { segments })
    }

    /// Raw (unescaped) segments.
    pub fn segments(&self) -> &[String] {
        &self.segments
    }

    /// Last segment (raw).
    pub fn name(&self) -> &str {
        self.segments.last().expect("paths are never empty")
    }

    /// Path without its last segment, or `None` for a single-segment path.
    pub fn parent(&self) -> Option<ObjectPath> {
        (self.segments.len() > 1).then(|| ObjectPath {
            segments: self.segments[..self.segments.len() - 1].to_vec(),
        })
    }

    /// Append one raw (unescaped) segment.
    pub fn join(&self, name: &str) -> Result<ObjectPath, PathError> {
        if name.is_empty() {
            return Err(PathError::EmptySegment {
                index: self.segments.len(),
            });
        }
        let mut segments = self.segments.clone();
        segments.push(name.to_owned());
        Ok(ObjectPath { segments })
    }

    /// Classify the root segment.
    pub fn root_kind(&self) -> RootKind {
        match self.segments[0].as_str() {
            ROOT_PROJECT => RootKind::Project,
            ROOT_DEVICES => RootKind::Devices,
            ROOT_NETWORKS => RootKind::Networks,
            other => RootKind::Plc(other.to_owned()),
        }
    }

    /// Whether `self` equals `ancestor` or lies below it.
    pub fn starts_with(&self, ancestor: &ObjectPath) -> bool {
        self.segments.starts_with(&ancestor.segments)
    }
}

impl fmt::Display for ObjectPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, s) in self.segments.iter().enumerate() {
            if i > 0 {
                f.write_str("/")?;
            }
            f.write_str(&escape_segment(s))?;
        }
        Ok(())
    }
}

impl FromStr for ObjectPath {
    type Err = PathError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        ObjectPath::parse(s)
    }
}

impl Serialize for ObjectPath {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for ObjectPath {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        ObjectPath::parse(&s).map_err(serde::de::Error::custom)
    }
}

impl JsonSchema for ObjectPath {
    fn schema_name() -> Cow<'static, str> {
        "ObjectPath".into()
    }

    fn inline_schema() -> bool {
        true
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "string",
            "minLength": 1,
            "description": "Stable object path: `/`-separated non-empty segments; `\\/` and `\\\\` escape a literal `/` and `\\` inside a name."
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn p(s: &str) -> ObjectPath {
        s.parse().unwrap()
    }

    #[test]
    fn escaped_slash_is_one_segment() {
        let path = p(r"a\/b");
        assert_eq!(path.segments(), ["a/b"]);
        assert_eq!(path.to_string(), r"a\/b");
        let path = p(r"a\\b/c");
        assert_eq!(path.segments(), [r"a\b", "c"]);
        assert_eq!(path.to_string(), r"a\\b/c");
        assert_eq!(p(r"x\\\/y").segments(), [r"x\/y"]);
    }

    #[test]
    fn typical_block_path() {
        let path = p("Plc_1/Program blocks/FB_Motor");
        assert_eq!(path.segments(), ["Plc_1", "Program blocks", "FB_Motor"]);
        assert_eq!(path.root_kind(), RootKind::Plc("Plc_1".into()));
        assert_eq!(path.name(), "FB_Motor");
        assert_eq!(path.parent().unwrap().to_string(), "Plc_1/Program blocks");
        assert_eq!(path.parent().unwrap().parent().unwrap().parent(), None);
        assert_eq!(
            path.parent().unwrap().join("FC 1/2").unwrap().to_string(),
            r"Plc_1/Program blocks/FC 1\/2"
        );
        assert!(path.starts_with(&p("Plc_1/Program blocks")));
        assert!(!p("Plc_10").starts_with(&p("Plc_1")));
    }

    #[test]
    fn root_kinds() {
        assert_eq!(p("Project").root_kind(), RootKind::Project);
        assert_eq!(p("Devices/PLC_1/Rail_0").root_kind(), RootKind::Devices);
        assert_eq!(p("Networks/PN_IE_1").root_kind(), RootKind::Networks);
        assert_eq!(p(r"Devices\/x").root_kind(), RootKind::Plc("Devices/x".into()));
    }

    #[test]
    fn rejects_malformed() {
        assert_eq!(ObjectPath::parse(""), Err(PathError::Empty));
        assert_eq!(ObjectPath::parse("/a"), Err(PathError::EmptySegment { index: 0 }));
        assert_eq!(ObjectPath::parse("a/"), Err(PathError::EmptySegment { index: 1 }));
        assert_eq!(
            ObjectPath::parse("a//b"),
            Err(PathError::EmptySegment { index: 1 })
        );
        assert_eq!(ObjectPath::parse(r"a\"), Err(PathError::TrailingBackslash));
        assert_eq!(ObjectPath::parse(r"a\\\"), Err(PathError::TrailingBackslash));
        assert_eq!(
            ObjectPath::parse(r"a\nb"),
            Err(PathError::InvalidEscape { ch: 'n', pos: 1 })
        );
        assert!(p("a").join("").is_err());
        assert!(ObjectPath::from_segments(Vec::<String>::new()).is_err());
        assert!(ObjectPath::from_segments(["a", ""]).is_err());
        assert_eq!(PathError::Empty.error_code(), crate::ErrorCode::ValidationFailed);
    }

    #[test]
    fn serde_as_string() {
        let path = p(r"Plc_1/PLC tags/A\/B");
        let json = serde_json::to_string(&path).unwrap();
        assert_eq!(json, r#""Plc_1/PLC tags/A\\/B""#);
        assert_eq!(serde_json::from_str::<ObjectPath>(&json).unwrap(), path);
        assert!(serde_json::from_str::<ObjectPath>(r#""a//b""#).is_err());
    }

    fn segment() -> impl Strategy<Value = String> {
        prop_oneof!["(?s).{1,12}", r"[a\\/]{1,6}", "[ -~]{1,8}"]
    }

    proptest! {
        #[test]
        fn format_parse_round_trip(v in prop::collection::vec(segment(), 1..8)) {
            let formatted = ObjectPath::from_segments(v.clone()).unwrap().to_string();
            let parsed = ObjectPath::parse(&formatted).unwrap();
            prop_assert_eq!(parsed.segments(), v.as_slice());
            prop_assert_eq!(parsed.to_string(), formatted);
        }

        #[test]
        fn parse_never_panics(s in "(?s).{0,24}") {
            if let Ok(path) = ObjectPath::parse(&s) {
                prop_assert_eq!(ObjectPath::parse(&path.to_string()).unwrap(), path);
            }
        }
    }
}
