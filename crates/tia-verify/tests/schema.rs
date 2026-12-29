//! Schema tests: the committed schema must match the generated one (drift test),
//! and sample reports must validate (or not) as expected.
//!
//! To regenerate the committed schema: `cargo run -q -p tia-verify -- schema > schemas/verify-report.schema.json`
//! or run this test with `TIA_UPDATE_SCHEMAS=1`.

use std::path::PathBuf;

use tia_verify::{Check, Status, TierId, VerifyReport};

fn committed_schema_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../schemas/verify-report.schema.json")
}

#[test]
fn committed_schema_does_not_drift() {
    let path = committed_schema_path();
    let generated = tia_verify::schema_text();
    if std::env::var_os("TIA_UPDATE_SCHEMAS").is_some() {
        std::fs::write(&path, &generated).unwrap();
    }
    let committed = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()))
        .replace("\r\n", "\n");
    assert_eq!(
        committed, generated,
        "schemas/verify-report.schema.json drifted from the model; regenerate with `tia-verify schema`"
    );
}

fn sample() -> VerifyReport {
    let mut r = VerifyReport::new("20261208-120000-abcdef", "host");
    r.git_sha = Some("0123456789abcdef".into());
    r.git_dirty = Some(false);
    r.versions_installed = vec!["V21".into()];
    r.add_check(
        TierId::T0,
        Check {
            id: "fmt".into(),
            required: true,
            status: Status::Pass,
            reason: None,
            duration_ms: 120,
            version: None,
            log_path: Some("artifacts/runs/x/fmt.log".into()),
            failing_tests: None,
        },
    );
    r.add_check(
        TierId::T1,
        Check {
            id: "unit".into(),
            required: true,
            status: Status::Fail,
            reason: Some("exit code 101".into()),
            duration_ms: 3000,
            version: None,
            log_path: Some("artifacts/runs/x/unit.log".into()),
            failing_tests: Some(vec!["policy::tests::denies_write".into()]),
        },
    );
    r.copy_acceptance(&serde_json::json!({"acceptance": {"AC-090": {"status": "in_progress"}}}))
        .unwrap();
    r.coverage = Some([("blocks".to_string(), 42.5)].into_iter().collect());
    r.finalize();
    r
}

#[test]
fn sample_report_is_schema_valid() {
    let v = serde_json::to_value(sample()).unwrap();
    tia_verify::validate(&v).unwrap();
}

/// Validates the sample against the committed schema file with the `jsonschema` crate.
#[test]
fn sample_report_validates_against_committed_schema_file() {
    let v = serde_json::to_value(sample()).unwrap();
    let committed: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(committed_schema_path()).unwrap()).unwrap();
    let validator = jsonschema::validator_for(&committed).unwrap();
    assert!(validator.is_valid(&v));
    let mut bad = v;
    bad["overall"] = "skipped".into();
    assert!(!validator.is_valid(&bad), "overall must not be skipped");
}

/// The committed schema encodes the key rules (pass|fail overall, pass|fail|skipped status,
/// strict objects).
#[test]
fn committed_schema_encodes_rules() {
    let s: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(committed_schema_path()).unwrap()).unwrap();
    assert_eq!(s["$defs"]["Overall"]["enum"], serde_json::json!(["pass", "fail"]));
    assert_eq!(
        s["$defs"]["Status"]["enum"],
        serde_json::json!(["pass", "fail", "skipped"])
    );
    assert_eq!(s["additionalProperties"], false);
    assert_eq!(s["$defs"]["Check"]["additionalProperties"], false);
}

#[test]
fn invalid_reports_are_rejected() {
    let good = serde_json::to_value(sample()).unwrap();

    let mut bad = good.clone();
    bad["overall"] = "skipped".into();
    assert!(tia_verify::validate(&bad).is_err(), "overall must not be skipped");

    let mut bad = good.clone();
    bad["tiers"]["T0"]["checks"][0]["status"] = "ok".into();
    assert!(tia_verify::validate(&bad).is_err());

    let mut bad = good.clone();
    bad["schema_version"] = 2.into();
    assert!(tia_verify::validate(&bad).is_err());

    let mut bad = good.clone();
    bad.as_object_mut().unwrap().remove("tiers");
    assert!(tia_verify::validate(&bad).is_err());

    let mut bad = good;
    bad["unexpected"] = true.into();
    assert!(tia_verify::validate(&bad).is_err());
}

#[test]
fn roundtrip_serde() {
    let r = sample();
    let text = serde_json::to_string(&r).unwrap();
    let back: VerifyReport = serde_json::from_str(&text).unwrap();
    assert_eq!(r, back);
}
