//! Per-domain coverage statistics and their rendering.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use serde::Serialize;

use crate::generic_tests::GenericTests;
use crate::ledger::{CoverageClass, Domain, Ledger};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Counts {
    pub total: usize,
    pub typed: usize,
    pub generic: usize,
    pub excluded: usize,
    pub todo: usize,
    /// Non-excluded entries with a test (own `tests`, or a generic-layer test of `coverage/generic-tests.toml`).
    pub tested: usize,
}

impl Counts {
    fn add(&mut self, class: CoverageClass) {
        self.total += 1;
        match class {
            CoverageClass::Typed => self.typed += 1,
            CoverageClass::Generic => self.generic += 1,
            CoverageClass::Excluded => self.excluded += 1,
            CoverageClass::Todo => self.todo += 1,
        }
    }

    /// tested / (total - excluded) in percent; `None` when nothing is in scope.
    pub fn percent_tested(&self) -> Option<f64> {
        let denom = self.total - self.excluded;
        (denom != 0).then(|| 100.0 * self.tested as f64 / denom as f64)
    }

    /// (typed + generic) / (total - excluded) in percent; `None` when nothing is in scope.
    pub fn percent_covered(&self) -> Option<f64> {
        let denom = self.total - self.excluded;
        if denom == 0 {
            None
        } else {
            Some(100.0 * (self.typed + self.generic) as f64 / denom as f64)
        }
    }
}

/// Statistics of one ledger.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LedgerStats {
    pub tia_version: String,
    pub domains: BTreeMap<Domain, Counts>,
    pub total: Counts,
}

#[derive(Serialize)]
struct JsonRow<'a> {
    domain: &'a str,
    #[serde(flatten)]
    counts: Counts,
    percent_covered: Option<f64>,
    percent_tested: Option<f64>,
}

#[derive(Serialize)]
struct JsonLedger<'a> {
    tia_version: &'a str,
    domains: Vec<JsonRow<'a>>,
    total: JsonRow<'a>,
}

impl LedgerStats {
    pub fn compute(ledger: &Ledger) -> Self {
        Self::compute_with(ledger, None)
    }

    /// Like [`compute`](Self::compute); with `generic` a generic entry also counts as tested when a
    /// generic-layer test covers its domain and kind.
    pub fn compute_with(ledger: &Ledger, generic: Option<&GenericTests>) -> Self {
        let mut domains = BTreeMap::new();
        let mut total = Counts::default();
        for e in ledger.entries.values() {
            let tested = match generic {
                Some(g) => g.is_tested(e),
                None => e.class != CoverageClass::Excluded && !e.tests.is_empty(),
            };
            let c = domains.entry(e.domain).or_insert_with(Counts::default);
            c.add(e.class);
            total.add(e.class);
            if tested {
                c.tested += 1;
                total.tested += 1;
            }
        }
        LedgerStats {
            tia_version: ledger.tia_version.clone(),
            domains,
            total,
        }
    }

    fn rows(&self) -> Vec<(&'static str, Counts)> {
        let mut rows: Vec<_> = self.domains.iter().map(|(d, c)| (d.as_str(), *c)).collect();
        rows.push(("TOTAL", self.total));
        rows
    }
}

fn pct(c: &Counts) -> String {
    c.percent_covered()
        .map_or_else(|| "-".to_string(), |p| format!("{p:.1}%"))
}

fn pct_tested(c: &Counts) -> String {
    c.percent_tested()
        .map_or_else(|| "-".to_string(), |p| format!("{p:.1}%"))
}

pub fn render_text(stats: &[LedgerStats]) -> String {
    let mut s = String::new();
    for st in stats {
        let _ = writeln!(s, "Ledger {}", st.tia_version);
        let _ = writeln!(
            s,
            "  {:<14} {:>7} {:>7} {:>7} {:>8} {:>7} {:>9} {:>7} {:>8}",
            "domain", "total", "typed", "generic", "excluded", "todo", "covered", "tested", "tested%"
        );
        for (name, c) in st.rows() {
            let _ = writeln!(
                s,
                "  {:<14} {:>7} {:>7} {:>7} {:>8} {:>7} {:>9} {:>7} {:>8}",
                name,
                c.total,
                c.typed,
                c.generic,
                c.excluded,
                c.todo,
                pct(&c),
                c.tested,
                pct_tested(&c)
            );
        }
    }
    s
}

pub fn render_md(stats: &[LedgerStats]) -> String {
    let mut s = String::new();
    if stats.is_empty() {
        s.push_str("_No ledgers yet (seed with Worker.Inspect)._\n");
        return s;
    }
    for st in stats {
        let _ = writeln!(s, "### {}\n", st.tia_version);
        s.push_str("| domain | total | typed | generic | excluded | todo | covered | tested | tested % |\n");
        s.push_str("|---|---:|---:|---:|---:|---:|---:|---:|---:|\n");
        for (name, c) in st.rows() {
            let name = if name == "TOTAL" {
                "**total**".to_string()
            } else {
                name.to_string()
            };
            let _ = writeln!(
                s,
                "| {} | {} | {} | {} | {} | {} | {} | {} | {} |",
                name,
                c.total,
                c.typed,
                c.generic,
                c.excluded,
                c.todo,
                pct(&c),
                c.tested,
                pct_tested(&c)
            );
        }
        s.push('\n');
    }
    s.push_str(
        "covered = (typed + generic) / (total - excluded); tested % = tested / (total - excluded), where a typed \
         entry is tested by its own tests and a generic one by a generic-layer test of coverage/generic-tests.toml \
         for its domain and member kind\n",
    );
    s
}

pub fn render_json(stats: &[LedgerStats]) -> String {
    let ledgers: Vec<JsonLedger<'_>> = stats
        .iter()
        .map(|st| JsonLedger {
            tia_version: &st.tia_version,
            domains: st
                .domains
                .iter()
                .map(|(d, c)| JsonRow {
                    domain: d.as_str(),
                    counts: *c,
                    percent_covered: c.percent_covered(),
                    percent_tested: c.percent_tested(),
                })
                .collect(),
            total: JsonRow {
                domain: "total",
                counts: st.total,
                percent_covered: st.total.percent_covered(),
                percent_tested: st.total.percent_tested(),
            },
        })
        .collect();
    let mut s = serde_json::to_string_pretty(&serde_json::json!({ "ledgers": ledgers })).expect("serializes");
    s.push('\n');
    s
}

pub const MD_BEGIN: &str = "<!-- tia-coverage:report:begin -->";
pub const MD_END: &str = "<!-- tia-coverage:report:end -->";

/// Replaces the text between the report markers in `doc`; `None` if the markers are missing.
pub fn splice_md(doc: &str, report: &str) -> Option<String> {
    let b = doc.find(MD_BEGIN)?;
    let e = doc[b..].find(MD_END)? + b;
    Some(format!("{}\n{}{}", &doc[..b + MD_BEGIN.len()], report, &doc[e..]))
}
