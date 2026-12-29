#![allow(dead_code)]
//! Shared test helpers. Sample names are invented (`Siemens.Engineering.Sample.*`); no real
//! Openness data is used.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use tia_coverage::domains::DomainRules;
use tia_coverage::inventory::{Member, MemberKind, RawInventory};
use tia_coverage::method_classes::MethodClasses;
use tia_coverage::rules::ClassRules;

/// Minimal temp dir (the `tempfile` crate needs windows-sys, which this host cannot build).
pub struct TempDir(PathBuf);

impl TempDir {
    pub fn new() -> Self {
        static N: AtomicU32 = AtomicU32::new(0);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let p = std::env::temp_dir().join(format!(
            "tia-coverage-test-{}-{}-{nanos}",
            std::process::id(),
            N.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&p).unwrap();
        TempDir(p)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

pub fn member(kind: MemberKind, type_name: &str, name: &str, params: &str) -> Member {
    let id = match kind {
        MemberKind::Type => format!("T:{type_name}"),
        MemberKind::Method => format!("M:{type_name}.{name}({params})"),
        MemberKind::Constructor => format!("M:{type_name}.#ctor({params})"),
        MemberKind::Property => format!("P:{type_name}.{name}"),
        MemberKind::Event => format!("E:{type_name}.{name}"),
        MemberKind::Field => format!("F:{type_name}.{name}"),
    };
    Member {
        id,
        assembly: "Siemens.Engineering.Sample".into(),
        type_name: type_name.into(),
        kind,
        name: name.into(),
        signature: format!("sig {name}({params})"),
        declaring_type: type_name.into(),
        is_static: false,
        obsolete: false,
    }
}

pub fn inventory(version: &str, members: Vec<Member>) -> RawInventory {
    RawInventory {
        tia_version: version.into(),
        generated_at: "2026-01-01T00:00:00Z".into(),
        assemblies: vec![],
        members,
    }
}

pub const DOMAINS: &str = r#"
[[rule]]
prefix = "Siemens.Engineering"
domain = "project"
[[rule]]
prefix = "Siemens.Engineering.Sample.HW"
domain = "hardware"
[[rule]]
prefix = "Siemens.Engineering.Sample.SW"
domain = "plc_software"
[[rule]]
prefix = "Siemens.Engineering.Sample.SW.Tags"
domain = "tags"
"#;

pub const RULES: &str = r#"
[[rule]]
pattern = "M:*.GetHashCode()"
class = "excluded"
reason = "object infrastructure"
[[rule]]
pattern = "?:Siemens.Engineering.Sample.AddIn.*"
class = "excluded"
reason = "add-in infrastructure"
[[rule]]
pattern = "E:Siemens.Engineering.Sample.Generic*"
kind = "event"
class = "generic"
"#;

pub struct Ctx {
    pub domains: DomainRules,
    pub rules: ClassRules,
    pub methods: MethodClasses,
}

impl Ctx {
    pub fn new(methods_toml: &str) -> Self {
        Ctx {
            domains: DomainRules::from_toml_str(DOMAINS).unwrap(),
            rules: ClassRules::from_toml_str(RULES).unwrap(),
            methods: MethodClasses::from_toml_str(methods_toml).unwrap(),
        }
    }

    pub fn seed_ctx(&self) -> tia_coverage::seed::SeedContext<'_> {
        tia_coverage::seed::SeedContext {
            domains: &self.domains,
            rules: &self.rules,
            methods: &self.methods,
        }
    }
}
