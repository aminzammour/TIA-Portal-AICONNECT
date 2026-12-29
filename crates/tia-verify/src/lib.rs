//! tia-verify — the verify-report model (SPEC §7.6), its JSON Schema and the
//! status rules of the verification pipeline.
//!
//! Rules (all covered by unit tests below):
//! * A tier is `fail` if any of its checks failed, `skipped` if all of its checks
//!   were skipped (or it has none), otherwise `pass`.
//! * `overall` is `pass` only if there is at least one required check and every
//!   required check has status `pass`. A required check that is `skipped` makes the
//!   overall result `fail`: **skipped is never pass**.

pub mod ir;
pub mod lad;

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;
use std::time::{SystemTime, UNIX_EPOCH};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Current report schema version.
pub const SCHEMA_VERSION: u32 = 1;

/// Errors of the report model.
#[derive(Debug, thiserror::Error)]
pub enum VerifyError {
    #[error("unknown status '{0}' (expected pass|fail|skipped)")]
    UnknownStatus(String),
    #[error("unknown tier '{0}' (expected T0..T5)")]
    UnknownTier(String),
    #[error("report does not match the schema: {0}")]
    SchemaInvalid(String),
    #[error("unsupported schema_version {0} (expected {SCHEMA_VERSION})")]
    UnsupportedSchemaVersion(u32),
}

/// Status of a check or tier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Pass,
    Fail,
    Skipped,
}

impl FromStr for Status {
    type Err = VerifyError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_ascii_lowercase().as_str() {
            "pass" => Ok(Status::Pass),
            "fail" => Ok(Status::Fail),
            "skipped" | "skip" => Ok(Status::Skipped),
            _ => Err(VerifyError::UnknownStatus(s.to_string())),
        }
    }
}

impl fmt::Display for Status {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(match self {
            Status::Pass => "pass",
            Status::Fail => "fail",
            Status::Skipped => "skipped",
        })
    }
}

/// Overall result: only pass or fail, never skipped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Overall {
    Pass,
    Fail,
}

impl fmt::Display for Overall {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(match self {
            Overall::Pass => "pass",
            Overall::Fail => "fail",
        })
    }
}

/// Verification tier (SPEC §7.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum TierId {
    T0,
    T1,
    T2,
    T3,
    T4,
    T5,
}

impl TierId {
    pub const ALL: [TierId; 6] = [
        TierId::T0,
        TierId::T1,
        TierId::T2,
        TierId::T3,
        TierId::T4,
        TierId::T5,
    ];
}

impl FromStr for TierId {
    type Err = VerifyError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_ascii_uppercase().as_str() {
            "T0" => Ok(TierId::T0),
            "T1" => Ok(TierId::T1),
            "T2" => Ok(TierId::T2),
            "T3" => Ok(TierId::T3),
            "T4" => Ok(TierId::T4),
            "T5" => Ok(TierId::T5),
            _ => Err(VerifyError::UnknownTier(s.to_string())),
        }
    }
}

impl fmt::Display for TierId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(&format!("{self:?}"))
    }
}

/// One check inside a tier.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Check {
    /// Stable check id, e.g. `fmt`, `clippy`, `unit`.
    pub id: String,
    /// Required checks decide the overall result.
    pub required: bool,
    pub status: Status,
    /// Why the check was skipped or failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub duration_ms: u64,
    /// TIA version the check ran against (T3/T4), if version-specific.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failing_tests: Option<Vec<String>>,
}

/// One tier with its computed status.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Tier {
    pub status: Status,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default)]
    pub checks: Vec<Check>,
}

impl Default for Tier {
    fn default() -> Self {
        Tier {
            status: Status::Skipped,
            reason: Some("no checks ran".into()),
            checks: Vec::new(),
        }
    }
}

impl Tier {
    /// Tier rule: fail if any check failed, skipped if all checks were skipped
    /// (or there are none), otherwise pass.
    pub fn compute_status(checks: &[Check]) -> Status {
        if checks.iter().any(|c| c.status == Status::Fail) {
            Status::Fail
        } else if checks.iter().all(|c| c.status == Status::Skipped) {
            Status::Skipped
        } else {
            Status::Pass
        }
    }

    /// Recomputes `status` and `reason` from the checks.
    pub fn recompute(&mut self) {
        self.status = Tier::compute_status(&self.checks);
        self.reason = match self.status {
            Status::Pass => None,
            Status::Fail => {
                let ids: Vec<&str> = self
                    .checks
                    .iter()
                    .filter(|c| c.status == Status::Fail)
                    .map(|c| c.id.as_str())
                    .collect();
                Some(format!("failed: {}", ids.join(", ")))
            }
            Status::Skipped => {
                if self.checks.is_empty() {
                    Some("no checks ran".into())
                } else {
                    let reasons: Vec<String> = self
                        .checks
                        .iter()
                        .map(|c| format!("{}: {}", c.id, c.reason.as_deref().unwrap_or("no reason given")))
                        .collect();
                    Some(format!("all checks skipped ({})", reasons.join("; ")))
                }
            }
        };
    }
}

/// The six tiers.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[allow(non_snake_case)]
pub struct Tiers {
    pub T0: Tier,
    pub T1: Tier,
    pub T2: Tier,
    pub T3: Tier,
    pub T4: Tier,
    pub T5: Tier,
}

impl Tiers {
    pub fn get(&self, id: TierId) -> &Tier {
        match id {
            TierId::T0 => &self.T0,
            TierId::T1 => &self.T1,
            TierId::T2 => &self.T2,
            TierId::T3 => &self.T3,
            TierId::T4 => &self.T4,
            TierId::T5 => &self.T5,
        }
    }

    pub fn get_mut(&mut self, id: TierId) -> &mut Tier {
        match id {
            TierId::T0 => &mut self.T0,
            TierId::T1 => &mut self.T1,
            TierId::T2 => &mut self.T2,
            TierId::T3 => &mut self.T3,
            TierId::T4 => &mut self.T4,
            TierId::T5 => &mut self.T5,
        }
    }
}

/// Acceptance-criterion state, copied from `STATUS.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AcState {
    Todo,
    InProgress,
    Done,
    Blocked,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AcStatus {
    pub status: AcState,
}

/// One benchmark result (T5).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Benchmark {
    pub id: String,
    pub value: f64,
    pub unit: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<Status>,
}

/// The verify report written to `artifacts/verify-report.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(
    title = "tia-mcp verify report",
    description = "SPEC §7.6. Skipped is never pass."
)]
pub struct VerifyReport {
    #[schemars(range(min = 1, max = 1))]
    pub schema_version: u32,
    pub run_id: String,
    /// RFC 3339 UTC timestamp.
    pub started_at: String,
    /// RFC 3339 UTC timestamp, set by `finalize`.
    pub finished_at: Option<String>,
    pub host: String,
    pub git_sha: Option<String>,
    pub git_dirty: Option<bool>,
    pub versions_installed: Vec<String>,
    pub tiers: Tiers,
    pub acceptance: BTreeMap<String, AcStatus>,
    /// Coverage percentage per domain; null until the coverage ledger reports it.
    pub coverage: Option<BTreeMap<String, f64>>,
    pub benchmarks: Option<Vec<Benchmark>>,
    pub overall: Overall,
}

impl VerifyReport {
    /// A new, empty report. Overall starts as `fail` until finalized.
    pub fn new(run_id: impl Into<String>, host: impl Into<String>) -> Self {
        VerifyReport {
            schema_version: SCHEMA_VERSION,
            run_id: run_id.into(),
            started_at: now_rfc3339(),
            finished_at: None,
            host: host.into(),
            git_sha: None,
            git_dirty: None,
            versions_installed: Vec::new(),
            tiers: Tiers::default(),
            acceptance: BTreeMap::new(),
            coverage: None,
            benchmarks: None,
            overall: Overall::Fail,
        }
    }

    /// Adds a check to a tier, replacing an earlier check with the same id
    /// (and version), and recomputes the tier status.
    pub fn add_check(&mut self, tier: TierId, check: Check) {
        let t = self.tiers.get_mut(tier);
        if let Some(existing) = t
            .checks
            .iter_mut()
            .find(|c| c.id == check.id && c.version == check.version)
        {
            *existing = check;
        } else {
            t.checks.push(check);
        }
        t.recompute();
    }

    /// Overall rule: pass only if at least one required check exists and every
    /// required check passed. Skipped required checks make the run fail.
    pub fn compute_overall(&self) -> Overall {
        let mut required = TierId::ALL
            .iter()
            .flat_map(|t| self.tiers.get(*t).checks.iter())
            .filter(|c| c.required);
        let mut any = false;
        let all_pass = required.all(|c| {
            any = true;
            c.status == Status::Pass
        });
        if any && all_pass {
            Overall::Pass
        } else {
            Overall::Fail
        }
    }

    /// Recomputes every tier and the overall status and sets `finished_at`.
    pub fn finalize(&mut self) {
        for t in TierId::ALL {
            self.tiers.get_mut(t).recompute();
        }
        self.overall = self.compute_overall();
        self.finished_at = Some(now_rfc3339());
    }

    /// Copies AC statuses from the contents of `STATUS.json`.
    pub fn copy_acceptance(&mut self, status_json: &serde_json::Value) -> Result<(), serde_json::Error> {
        self.acceptance.clear();
        if let Some(map) = status_json.get("acceptance").and_then(|a| a.as_object()) {
            for (id, entry) in map {
                let status: AcState =
                    serde_json::from_value(entry.get("status").cloned().unwrap_or(serde_json::Value::Null))?;
                self.acceptance.insert(id.clone(), AcStatus { status });
            }
        }
        Ok(())
    }

    /// Short human-readable summary table.
    pub fn summary(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!(
            "run {}  overall: {}\n",
            self.run_id,
            self.overall.to_string().to_uppercase()
        ));
        out.push_str(&format!(
            "{:<4} {:<20} {:<8} {:<8} {:>9}  reason\n",
            "tier", "check", "req", "status", "ms"
        ));
        for t in TierId::ALL {
            let tier = self.tiers.get(t);
            if tier.checks.is_empty() {
                out.push_str(&format!(
                    "{:<4} {:<20} {:<8} {:<8} {:>9}  no checks ran\n",
                    t, "-", "-", "skipped", "-"
                ));
            }
            for c in &tier.checks {
                let id = match &c.version {
                    Some(v) => format!("{}@{}", c.id, v),
                    None => c.id.clone(),
                };
                out.push_str(&format!(
                    "{:<4} {:<20} {:<8} {:<8} {:>9}  {}\n",
                    t,
                    id,
                    if c.required { "required" } else { "optional" },
                    c.status,
                    c.duration_ms,
                    c.reason.as_deref().unwrap_or("")
                ));
            }
        }
        out
    }
}

/// JSON Schema of the report, as generated by schemars.
pub fn schema() -> serde_json::Value {
    serde_json::to_value(schemars::schema_for!(VerifyReport)).expect("schema serializes")
}

/// Pretty-printed schema text (what `tia-verify schema` prints and what is committed
/// as `schemas/verify-report.schema.json`).
pub fn schema_text() -> String {
    let mut s = serde_json::to_string_pretty(&schema()).expect("schema serializes");
    s.push('\n');
    s
}

/// Validates a report (as JSON) against the schema.
///
/// Validates with the `jsonschema` crate against the generated JSON Schema, then performs a
/// strict serde round-trip (`deny_unknown_fields`) and checks `schema_version`.
pub fn validate(instance: &serde_json::Value) -> Result<(), VerifyError> {
    {
        let validator = jsonschema::validator_for(&schema())
            .map_err(|e| VerifyError::SchemaInvalid(format!("bad schema: {e}")))?;
        let errors: Vec<String> = validator
            .iter_errors(instance)
            .map(|e| format!("{} at {}", e, e.instance_path()))
            .collect();
        if !errors.is_empty() {
            return Err(VerifyError::SchemaInvalid(errors.join("; ")));
        }
    }
    serde_json::from_value::<VerifyReport>(instance.clone())
        .map_err(|e| VerifyError::SchemaInvalid(e.to_string()))?;
    if let Some(v) = instance.get("schema_version").and_then(|v| v.as_u64())
        && v != u64::from(SCHEMA_VERSION)
    {
        return Err(VerifyError::UnsupportedSchemaVersion(v as u32));
    }
    Ok(())
}

/// Current UTC time as RFC 3339 with millisecond precision.
pub fn now_rfc3339() -> String {
    let d = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    format_rfc3339(d.as_secs() as i64, d.subsec_millis())
}

/// Formats seconds since the Unix epoch (UTC) as RFC 3339.
pub fn format_rfc3339(secs: i64, millis: u32) -> String {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (h, m, s) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    // Civil-from-days (Howard Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}T{h:02}:{m:02}:{s:02}.{millis:03}Z")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(id: &str, required: bool, status: Status) -> Check {
        Check {
            id: id.into(),
            required,
            status,
            reason: None,
            duration_ms: 1,
            version: None,
            log_path: None,
            failing_tests: None,
        }
    }

    #[test]
    fn tier_fail_if_any_check_fails() {
        let c = [
            check("a", true, Status::Pass),
            check("b", false, Status::Fail),
            check("c", true, Status::Skipped),
        ];
        assert_eq!(Tier::compute_status(&c), Status::Fail);
    }

    #[test]
    fn tier_skipped_if_all_skipped_or_empty() {
        assert_eq!(Tier::compute_status(&[]), Status::Skipped);
        let c = [
            check("a", true, Status::Skipped),
            check("b", false, Status::Skipped),
        ];
        assert_eq!(Tier::compute_status(&c), Status::Skipped);
    }

    #[test]
    fn tier_pass_if_some_pass_and_none_fail() {
        let c = [check("a", true, Status::Pass), check("b", false, Status::Skipped)];
        assert_eq!(Tier::compute_status(&c), Status::Pass);
    }

    #[test]
    fn overall_pass_when_all_required_pass() {
        let mut r = VerifyReport::new("r", "h");
        r.add_check(TierId::T0, check("fmt", true, Status::Pass));
        r.add_check(TierId::T0, check("dotnet-build", false, Status::Skipped));
        r.add_check(TierId::T1, check("unit", true, Status::Pass));
        r.finalize();
        assert_eq!(r.overall, Overall::Pass);
        assert_eq!(r.tiers.T0.status, Status::Pass);
        assert_eq!(r.tiers.T3.status, Status::Skipped);
    }

    #[test]
    fn required_skipped_is_never_pass() {
        let mut r = VerifyReport::new("r", "h");
        r.add_check(TierId::T0, check("fmt", true, Status::Pass));
        r.add_check(TierId::T0, check("deny", true, Status::Skipped));
        r.finalize();
        assert_eq!(r.overall, Overall::Fail);
        assert_eq!(r.tiers.T0.status, Status::Pass);
    }

    #[test]
    fn required_fail_fails_overall() {
        let mut r = VerifyReport::new("r", "h");
        r.add_check(TierId::T1, check("unit", true, Status::Fail));
        r.finalize();
        assert_eq!(r.overall, Overall::Fail);
        assert_eq!(r.tiers.T1.status, Status::Fail);
    }

    #[test]
    fn optional_fail_does_not_fail_overall_but_fails_tier() {
        let mut r = VerifyReport::new("r", "h");
        r.add_check(TierId::T0, check("fmt", true, Status::Pass));
        r.add_check(TierId::T0, check("extra", false, Status::Fail));
        r.finalize();
        assert_eq!(r.overall, Overall::Pass);
        assert_eq!(r.tiers.T0.status, Status::Fail);
    }

    #[test]
    fn empty_or_only_optional_report_fails() {
        let mut r = VerifyReport::new("r", "h");
        r.finalize();
        assert_eq!(r.overall, Overall::Fail);
        r.add_check(TierId::T3, check("t3", false, Status::Skipped));
        r.finalize();
        assert_eq!(r.overall, Overall::Fail);
    }

    #[test]
    fn explicit_t3_with_nothing_run_fails() {
        let mut r = VerifyReport::new("r", "h");
        let mut c = check("t3-integration", true, Status::Skipped);
        c.reason = Some("T3 not implemented yet".into());
        r.add_check(TierId::T3, c);
        r.finalize();
        assert_eq!(r.overall, Overall::Fail);
        assert_eq!(r.tiers.T3.status, Status::Skipped);
        assert!(
            r.tiers
                .T3
                .reason
                .as_deref()
                .unwrap()
                .contains("T3 not implemented yet")
        );
    }

    #[test]
    fn add_check_replaces_same_id() {
        let mut r = VerifyReport::new("r", "h");
        r.add_check(TierId::T0, check("fmt", true, Status::Fail));
        r.add_check(TierId::T0, check("fmt", true, Status::Pass));
        assert_eq!(r.tiers.T0.checks.len(), 1);
        assert_eq!(r.tiers.T0.status, Status::Pass);
    }

    #[test]
    fn copies_acceptance_from_status_json() {
        let status = serde_json::json!({
            "acceptance": {
                "AC-001": {"milestone": "M0", "status": "done"},
                "AC-002": {"milestone": "M0", "status": "in_progress"}
            }
        });
        let mut r = VerifyReport::new("r", "h");
        r.copy_acceptance(&status).unwrap();
        assert_eq!(r.acceptance["AC-001"].status, AcState::Done);
        assert_eq!(r.acceptance["AC-002"].status, AcState::InProgress);
        assert!(
            r.copy_acceptance(&serde_json::json!({"acceptance": {"AC-1": {"status": "maybe"}}}))
                .is_err()
        );
    }

    #[test]
    fn parses_status_and_tier() {
        assert_eq!("PASS".parse::<Status>().unwrap(), Status::Pass);
        assert!("ok".parse::<Status>().is_err());
        assert_eq!("t3".parse::<TierId>().unwrap(), TierId::T3);
        assert!("T6".parse::<TierId>().is_err());
    }

    #[test]
    fn rfc3339_formatting() {
        assert_eq!(format_rfc3339(0, 0), "1970-01-01T00:00:00.000Z");
        assert_eq!(format_rfc3339(951_782_400, 5), "2000-02-29T00:00:00.005Z");
        assert_eq!(format_rfc3339(1_796_688_000, 0), "2026-12-08T00:00:00.000Z");
    }
}
