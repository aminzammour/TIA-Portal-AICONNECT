//! Safety class of Openness methods reached through the generic object layer
//! (`tia_object.invoke`), from `policy/method-classes.toml`.
//!
//! Wraps [`tia_coverage::method_classes::MethodClasses`] (one loader shared with the coverage
//! ledger) and maps its class onto [`tia_protocol::SafetyClass`]. Unclassified methods are X:
//! blocked unless `confirm:true` (and never allowed in `readonly`).

use std::path::Path;

use tia_coverage::method_classes::{Class, ClassSource, MethodClasses};
use tia_protocol::SafetyClass;

pub use tia_coverage::Error as MethodPolicyError;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MethodPolicy {
    classes: MethodClasses,
}

fn map(c: Class) -> SafetyClass {
    match c {
        Class::R => SafetyClass::R,
        Class::W => SafetyClass::W,
        Class::X => SafetyClass::X,
        Class::D => SafetyClass::D,
    }
}

impl MethodPolicy {
    pub fn load(path: &Path) -> Result<Self, MethodPolicyError> {
        Ok(MethodPolicy {
            classes: MethodClasses::load(path)?,
        })
    }

    pub fn from_toml_str(text: &str) -> Result<Self, MethodPolicyError> {
        Ok(MethodPolicy {
            classes: MethodClasses::from_toml_str(text)?,
        })
    }

    /// Class of a member id (explicit > longest pattern > default X).
    pub fn class_of(&self, member_id: &str) -> SafetyClass {
        map(self.classes.class_of(member_id).0)
    }

    /// True if the member has an explicit or pattern entry.
    pub fn is_classified(&self, member_id: &str) -> bool {
        self.classes.class_of(member_id).1 != ClassSource::Default
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    const TOML: &str = r#"
[[method]]
id = "M:Ns.Block.Export(System.IO.FileInfo)"
class = "R"

[[method]]
id = "M:Ns.Block.Delete"
class = "X"

[[method]]
id = "M:Ns.Device.Download"
class = "D"

[[pattern]]
prefix = "M:Ns.Block."
class = "W"

[[pattern]]
prefix = "M:Ns.Block.Get"
class = "R"
"#;

    #[test]
    fn loads_from_file_and_maps_classes() {
        let mut f = tempfile::NamedTempFile::new().unwrap();
        f.write_all(TOML.as_bytes()).unwrap();
        let p = MethodPolicy::load(f.path()).unwrap();
        assert_eq!(
            p.class_of("M:Ns.Block.Export(System.IO.FileInfo)"),
            SafetyClass::R
        );
        assert_eq!(p.class_of("M:Ns.Block.Delete"), SafetyClass::X);
        assert_eq!(p.class_of("M:Ns.Device.Download"), SafetyClass::D);
        assert_eq!(p.class_of("M:Ns.Block.SetName(System.String)"), SafetyClass::W);
        assert_eq!(
            p.class_of("M:Ns.Block.GetAttribute(System.String)"),
            SafetyClass::R
        );
        assert!(p.is_classified("M:Ns.Block.Anything"));
    }

    #[test]
    fn unclassified_is_x() {
        let p = MethodPolicy::from_toml_str(TOML).unwrap();
        assert_eq!(p.class_of("M:Other.Type.Method"), SafetyClass::X);
        assert!(!p.is_classified("M:Other.Type.Method"));
        assert_eq!(MethodPolicy::default().class_of("anything"), SafetyClass::X);
    }

    #[test]
    fn invalid_files_rejected() {
        assert!(MethodPolicy::from_toml_str("[[method]]\nid = \"a\"\nclass = \"Q\"\n").is_err());
        assert!(
            MethodPolicy::from_toml_str(
                "[[method]]\nid = \"a\"\nclass = \"R\"\n[[method]]\nid = \"a\"\nclass = \"W\"\n"
            )
            .is_err()
        );
        assert!(MethodPolicy::load(Path::new("does/not/exist.toml")).is_err());
    }

    #[test]
    fn repo_file_loads() {
        let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../policy/method-classes.toml");
        if p.exists() {
            MethodPolicy::load(&p).unwrap();
        }
    }
}
