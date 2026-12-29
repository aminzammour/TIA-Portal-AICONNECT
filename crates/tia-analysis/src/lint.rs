//! Lint with rules configured in TOML (`policy/lint-rules.toml` holds the defaults).

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::analysis::{block_metrics, unused_members};
use crate::index::Index;
use crate::model::{Block, BlockKind, Location, Scope};

/// Finding severity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    /// Informational.
    Info,
    /// Warning.
    Warning,
    /// Error.
    Error,
}

/// Name style.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum NameStyle {
    /// Anything.
    Any,
    /// `[A-Za-z_][A-Za-z0-9_]*` (no spaces or special characters).
    Identifier,
    /// `PascalCase` (upper first letter, letters/digits, `_` allowed between words).
    Pascal,
    /// `camelCase`.
    Camel,
    /// `snake_case`.
    Snake,
    /// `UPPER_SNAKE`.
    UpperSnake,
}

impl NameStyle {
    /// Name as written in the rules file.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Any => "any",
            Self::Identifier => "identifier",
            Self::Pascal => "pascal",
            Self::Camel => "camel",
            Self::Snake => "snake",
            Self::UpperSnake => "upper_snake",
        }
    }

    /// True when `s` follows the style.
    pub fn matches(self, s: &str) -> bool {
        let ident = crate::lex::is_plain_ident(s);
        let first = s.chars().next();
        match self {
            Self::Any => true,
            Self::Identifier => ident,
            Self::Pascal => ident && first.is_some_and(|c| c.is_ascii_uppercase()),
            Self::Camel => ident && first.is_some_and(|c| c.is_ascii_lowercase()) && !s.contains('_'),
            Self::Snake => ident && !s.chars().any(|c| c.is_ascii_uppercase()),
            Self::UpperSnake => ident && !s.chars().any(|c| c.is_ascii_lowercase()),
        }
    }
}

/// Naming pattern for one kind of object.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NamePattern {
    /// Required prefix.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefix: Option<String>,
    /// Required suffix.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suffix: Option<String>,
    /// Style of the part between prefix and suffix.
    #[serde(default = "style_identifier")]
    pub style: NameStyle,
    /// Maximum length.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_len: Option<usize>,
}

fn style_identifier() -> NameStyle {
    NameStyle::Identifier
}

impl NamePattern {
    /// Violation message, or `None` when `name` matches.
    pub fn check(&self, name: &str) -> Option<String> {
        let mut core = name;
        if let Some(p) = &self.prefix {
            match core.strip_prefix(p.as_str()) {
                Some(r) => core = r,
                None => return Some(format!("must start with {p:?}")),
            }
        }
        if let Some(s) = &self.suffix {
            match core.strip_suffix(s.as_str()) {
                Some(r) => core = r,
                None => return Some(format!("must end with {s:?}")),
            }
        }
        if !self.style.matches(core) {
            return Some(format!("{core:?} is not {} style", self.style.as_str()));
        }
        if let Some(m) = self.max_len
            && name.chars().count() > m
        {
            return Some(format!("longer than {m} characters"));
        }
        None
    }
}

/// Rule switch + severity.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Toggle {
    /// Enabled.
    #[serde(default = "yes")]
    pub enabled: bool,
    /// Severity.
    #[serde(default = "warning")]
    pub severity: Severity,
}

fn yes() -> bool {
    true
}
fn warning() -> Severity {
    Severity::Warning
}

impl Default for Toggle {
    fn default() -> Self {
        Self {
            enabled: true,
            severity: Severity::Warning,
        }
    }
}

/// `naming` rule.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NamingRule {
    /// Enabled.
    #[serde(default = "yes")]
    pub enabled: bool,
    /// Severity.
    #[serde(default = "warning")]
    pub severity: Severity,
    /// Patterns by kind: `ob fb fc global_db instance_db udt tag member_input member_output
    /// member_inout member_static member_temp member_constant udt_member`.
    #[serde(default)]
    pub kinds: BTreeMap<String, NamePattern>,
}

/// `comment-coverage` rule.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CommentCoverageRule {
    /// Enabled.
    #[serde(default = "yes")]
    pub enabled: bool,
    /// Severity.
    #[serde(default = "warning")]
    pub severity: Severity,
    /// Minimum share of networks with a title or a comment (0..1).
    #[serde(default = "half")]
    pub min_ratio: f64,
    /// Only blocks with at least this many graphic networks.
    #[serde(default = "two")]
    pub min_networks: usize,
    /// Also require a block comment or title on FB/FC.
    #[serde(default)]
    pub require_block_comment: bool,
}

fn half() -> f64 {
    0.5
}
fn two() -> usize {
    2
}

/// `network-size` rule.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NetworkSizeRule {
    /// Enabled.
    #[serde(default = "yes")]
    pub enabled: bool,
    /// Severity.
    #[serde(default = "warning")]
    pub severity: Severity,
    /// Maximum instructions per graphic network.
    #[serde(default = "twenty")]
    pub max_instructions: usize,
}

fn twenty() -> usize {
    20
}

/// `magic-number` rule.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MagicNumberRule {
    /// Enabled.
    #[serde(default = "yes")]
    pub enabled: bool,
    /// Severity.
    #[serde(default = "warning")]
    pub severity: Severity,
    /// Literals that are always fine (compared after normalization: booleans and typed literals upper case).
    #[serde(default)]
    pub allowed: Vec<String>,
    /// Ignore typed literals (`T#5s`, `16#FF`).
    #[serde(default = "yes")]
    pub ignore_typed: bool,
    /// Ignore string literals.
    #[serde(default = "yes")]
    pub ignore_strings: bool,
}

/// `unused-local` rule.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UnusedLocalsRule {
    /// Enabled.
    #[serde(default = "yes")]
    pub enabled: bool,
    /// Severity.
    #[serde(default = "warning")]
    pub severity: Severity,
    /// Sections checked.
    #[serde(default)]
    pub sections: Vec<String>,
}

/// `complexity` rule (SCL).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ComplexityRule {
    /// Enabled.
    #[serde(default = "yes")]
    pub enabled: bool,
    /// Severity.
    #[serde(default = "warning")]
    pub severity: Severity,
    /// Maximum cyclomatic complexity per block.
    #[serde(default = "fifteen")]
    pub max_cyclomatic: u32,
    /// Maximum control nesting.
    #[serde(default = "four")]
    pub max_nesting: u32,
}

fn fifteen() -> u32 {
    15
}
fn four() -> u32 {
    4
}

/// Lint configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LintConfig {
    /// Format version (1).
    pub version: u32,
    /// `naming`.
    pub naming: NamingRule,
    /// `comment-coverage`.
    pub comment_coverage: CommentCoverageRule,
    /// `network-size`.
    pub network_size: NetworkSizeRule,
    /// `magic-number`.
    pub magic_numbers: MagicNumberRule,
    /// `unused-local`.
    pub unused_locals: UnusedLocalsRule,
    /// `complexity`.
    pub complexity: ComplexityRule,
    /// `multiple-writers`: the same operand driven by plain coils in more than one place.
    pub multiple_writers: Toggle,
    /// `constant-condition`: a comparison of an operand with itself or of two constants.
    #[serde(default)]
    pub constant_condition: Toggle,
    /// `instance-reuse`: one timer / counter / FB instance called in more than one place.
    #[serde(default)]
    pub instance_reuse: Toggle,
    /// `set-without-reset`: an operand only ever set (S coil), never reset or written otherwise.
    #[serde(default)]
    pub set_without_reset: Toggle,
    /// `write-to-input`: a write to a process image input (`%I` address or a tag on one).
    #[serde(default)]
    pub write_to_input: Toggle,
    /// `temp-read-before-write`: a Temp member read in a network before any write to it in the block.
    #[serde(default)]
    pub temp_read_before_write: Toggle,
    /// `duplicate-network`: a network that is an exact copy of an earlier network of the same block.
    #[serde(default)]
    pub duplicate_network: DuplicateNetworkRule,
    /// `foreign-line`: a block of one machine line that references a tag, DB, member, block or address of
    /// another line (only when lines are declared here or passed with the call).
    #[serde(default)]
    pub foreign_line: ForeignLineRule,
}

/// `duplicate-network` rule.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DuplicateNetworkRule {
    /// Enabled.
    #[serde(default = "yes")]
    pub enabled: bool,
    /// Severity.
    #[serde(default = "warning")]
    pub severity: Severity,
    /// Only networks with at least this many instructions.
    #[serde(default = "three")]
    pub min_instructions: usize,
}

fn three() -> usize {
    3
}

impl Default for DuplicateNetworkRule {
    fn default() -> Self {
        Self {
            enabled: true,
            severity: Severity::Warning,
            min_instructions: 3,
        }
    }
}

/// `foreign-line` rule.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ForeignLineRule {
    /// Enabled (the rule runs only when `lines` is not empty).
    #[serde(default = "yes")]
    pub enabled: bool,
    /// Severity.
    #[serde(default = "warning")]
    pub severity: Severity,
    /// The machine lines (`tia_code lint` param `lines` replaces them).
    #[serde(default)]
    pub lines: Vec<crate::lines::LineSpec>,
}

impl Default for ForeignLineRule {
    fn default() -> Self {
        Self {
            enabled: true,
            severity: Severity::Warning,
            lines: Vec::new(),
        }
    }
}

/// Which rules a lint call reports.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LintProfile {
    /// Every enabled rule (default, as before profiles existed).
    #[default]
    All,
    /// Logic rules only (likely bugs): multiple-writers, constant-condition, instance-reuse,
    /// set-without-reset, write-to-input, temp-read-before-write, duplicate-network, foreign-line.
    Bugs,
    /// Style rules only: naming, comment-coverage, network-size, magic-number, unused-local, complexity.
    Style,
}

/// Logic rules (profile `bugs`).
pub const LOGIC_RULES: &[&str] = &[
    "multiple-writers",
    "constant-condition",
    "instance-reuse",
    "set-without-reset",
    "write-to-input",
    "temp-read-before-write",
    "duplicate-network",
    "foreign-line",
];

/// `logic` for the rules of [`LOGIC_RULES`], else `style`.
pub fn rule_category(rule: &str) -> &'static str {
    if LOGIC_RULES.contains(&rule) {
        "logic"
    } else {
        "style"
    }
}

impl LintProfile {
    /// True when findings of `rule` belong to the profile.
    pub fn includes(self, rule: &str) -> bool {
        match self {
            Self::All => true,
            Self::Bugs => rule_category(rule) == "logic",
            Self::Style => rule_category(rule) == "style",
        }
    }
}

/// The default rules (same content as `policy/lint-rules.toml`).
pub const DEFAULT_RULES_TOML: &str = include_str!("../../../policy/lint-rules.toml");

impl Default for LintConfig {
    fn default() -> Self {
        Self::from_toml(DEFAULT_RULES_TOML).unwrap_or_else(|e| panic!("policy/lint-rules.toml: {e}"))
    }
}

impl LintConfig {
    /// Parses a rules file.
    pub fn from_toml(s: &str) -> Result<Self, String> {
        let c: Self = toml::from_str(s).map_err(|e| e.to_string())?;
        if c.version != 1 {
            return Err(format!("unsupported lint rules version {}", c.version));
        }
        for k in c.naming.kinds.keys() {
            if !NAME_KINDS.contains(&k.as_str()) {
                return Err(format!(
                    "naming.kinds.{k}: unknown kind (known: {})",
                    NAME_KINDS.join(", ")
                ));
            }
        }
        crate::lines::Lines::new(&c.foreign_line.lines).map_err(|e| format!("foreign_line.{e}"))?;
        Ok(c)
    }
}

/// Kinds accepted under `naming.kinds`.
pub const NAME_KINDS: &[&str] = &[
    "ob",
    "fb",
    "fc",
    "global_db",
    "instance_db",
    "udt",
    "tag",
    "member_input",
    "member_output",
    "member_inout",
    "member_static",
    "member_temp",
    "member_constant",
    "udt_member",
];

/// A lint finding.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
pub struct Finding {
    /// Rule id (`naming`, `comment-coverage`, `network-size`, `magic-number`, `unused-local`,
    /// `complexity`, `multiple-writers`, `constant-condition`, `instance-reuse`, `set-without-reset`,
    /// `write-to-input`, `temp-read-before-write`, `duplicate-network`, `foreign-line`).
    pub rule: String,
    /// Severity.
    pub severity: Severity,
    /// Where.
    pub location: Location,
    /// Symbol concerned.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub symbol: Option<String>,
    /// Message.
    pub message: String,
}

fn kind_key(k: BlockKind) -> &'static str {
    match k {
        BlockKind::Ob => "ob",
        BlockKind::Fb => "fb",
        BlockKind::Fc => "fc",
        BlockKind::GlobalDb | BlockKind::ArrayDb => "global_db",
        BlockKind::InstanceDb => "instance_db",
    }
}

fn section_key(s: &str) -> Option<&'static str> {
    Some(match s {
        "Input" => "member_input",
        "Output" => "member_output",
        "InOut" => "member_inout",
        "Static" => "member_static",
        "Temp" => "member_temp",
        "Constant" => "member_constant",
        _ => return None,
    })
}

struct Out<'c> {
    v: Vec<Finding>,
    _c: &'c LintConfig,
}

impl Out<'_> {
    fn push(
        &mut self,
        rule: &str,
        severity: Severity,
        location: Location,
        symbol: Option<String>,
        message: String,
    ) {
        self.v.push(Finding {
            rule: rule.into(),
            severity,
            location,
            symbol,
            message,
        });
    }
}

/// Runs every enabled rule.
pub fn lint(ix: &Index<'_>, cfg: &LintConfig) -> Vec<Finding> {
    let p = ix.project;
    let mut out = Out {
        v: Vec::new(),
        _c: cfg,
    };
    let nr = &cfg.naming;
    if nr.enabled {
        let mut check = |key: &str, name: &str, loc: Location, sym: String| {
            if let Some(pat) = nr.kinds.get(key)
                && let Some(msg) = pat.check(name)
            {
                out.push(
                    "naming",
                    nr.severity,
                    loc,
                    Some(sym),
                    format!("{key} name {name:?} {msg}"),
                );
            }
        };
        for b in &p.blocks {
            check(
                kind_key(b.kind),
                &b.name,
                b.location(),
                format!("block:{}", b.name),
            );
            if b.kind.is_db() && b.db_type.is_some() {
                continue;
            }
            for m in &b.members {
                if let Some(k) = section_key(&m.section) {
                    let mut l = b.location();
                    l.line = m.line;
                    check(k, &m.name, l, format!("member:block:{}/{}", b.name, m.name));
                }
            }
        }
        for t in &p.udts {
            let l = Location {
                file: t.file.clone(),
                unit: t.name.clone(),
                network: None,
                line: t.line,
                part: None,
            };
            check("udt", &t.name, l.clone(), format!("udt:{}", t.name));
            for m in &t.members {
                let mut l = l.clone();
                l.line = m.line;
                check(
                    "udt_member",
                    &m.name,
                    l,
                    format!("member:udt:{}/{}", t.name, m.name),
                );
            }
        }
        for tt in &p.tag_tables {
            for g in &tt.tags {
                let l = Location {
                    file: tt.file.clone(),
                    unit: tt.name.clone(),
                    network: None,
                    line: None,
                    part: None,
                };
                check("tag", &g.name, l, format!("tag:{}", g.name));
            }
        }
    }
    for b in p.blocks.iter().filter(|b| b.kind.is_code()) {
        lint_block(ix, cfg, b, &mut out);
    }
    if cfg.multiple_writers.enabled {
        let mut coil: BTreeMap<(String, String), Vec<Location>> = BTreeMap::new();
        for u in &ix.uses {
            if u.instr.as_deref() == Some("Coil") && u.kind.writes() {
                let key = if u.scope == Scope::Local {
                    (u.block.clone(), u.operand.clone())
                } else {
                    (String::new(), u.operand.clone())
                };
                coil.entry(key).or_default().push(u.location.clone());
            }
        }
        for ((_, op), mut locs) in coil {
            if locs.len() > 1 {
                locs.sort();
                let first = locs[0].clone();
                let others: Vec<String> = locs
                    .iter()
                    .skip(1)
                    .map(|l| format!("{} network {}", l.unit, l.network.unwrap_or(0)))
                    .collect();
                out.push(
                    "multiple-writers",
                    cfg.multiple_writers.severity,
                    first,
                    Some(op.clone()),
                    format!(
                        "{op} is driven by {} coils (also {})",
                        locs.len(),
                        others.join(", ")
                    ),
                );
            }
        }
    }
    let mut v = out.v;
    v.extend(crate::lint_logic::run(ix, cfg));
    v.sort();
    v
}

fn lint_block(ix: &Index<'_>, cfg: &LintConfig, b: &Block, out: &mut Out<'_>) {
    let graphic: Vec<_> = b.networks.iter().filter(|n| n.control.is_none()).collect();
    let cc = &cfg.comment_coverage;
    if cc.enabled {
        if graphic.len() >= cc.min_networks.max(1) {
            let documented = graphic
                .iter()
                .filter(|n| n.title.is_some() || n.comment.is_some())
                .count();
            let ratio = documented as f64 / graphic.len() as f64;
            if ratio + 1e-9 < cc.min_ratio {
                out.push(
                    "comment-coverage",
                    cc.severity,
                    b.location(),
                    Some(format!("block:{}", b.name)),
                    format!(
                        "{documented} of {} networks have a title or comment ({:.0}% < {:.0}%)",
                        graphic.len(),
                        ratio * 100.0,
                        cc.min_ratio * 100.0
                    ),
                );
            }
        }
        if cc.require_block_comment
            && matches!(b.kind, BlockKind::Fb | BlockKind::Fc)
            && b.comment.is_none()
            && b.title.is_none()
        {
            out.push(
                "comment-coverage",
                cc.severity,
                b.location(),
                Some(format!("block:{}", b.name)),
                "block has no title or comment".into(),
            );
        }
    }
    let ns = &cfg.network_size;
    if ns.enabled {
        for n in &graphic {
            if n.instrs.len() > ns.max_instructions {
                let l = Location {
                    file: b.file.clone(),
                    unit: b.name.clone(),
                    network: Some(n.index),
                    line: n.line,
                    part: None,
                };
                out.push(
                    "network-size",
                    ns.severity,
                    l,
                    Some(format!("block:{}", b.name)),
                    format!(
                        "network {} has {} instructions (max {})",
                        n.index,
                        n.instrs.len(),
                        ns.max_instructions
                    ),
                );
            }
        }
    }
    let mn = &cfg.magic_numbers;
    if mn.enabled {
        for n in &b.networks {
            for l in &n.literals {
                let t = &l.text;
                let typed = t.contains('#');
                let string = t.starts_with('\'');
                if (typed && mn.ignore_typed)
                    || (string && mn.ignore_strings)
                    || mn.allowed.iter().any(|a| a.eq_ignore_ascii_case(t))
                {
                    continue;
                }
                out.push(
                    "magic-number",
                    mn.severity,
                    l.location.clone(),
                    None,
                    format!("literal {t} in code; use a named constant"),
                );
            }
        }
    }
    let ul = &cfg.unused_locals;
    if ul.enabled {
        for (name, sec) in unused_members(ix, b) {
            if !ul.sections.iter().any(|s| s.eq_ignore_ascii_case(&sec)) {
                continue;
            }
            // FB statics and outputs may be used from outside through the instance.
            let mut l = b.location();
            l.line = b.member(&name).and_then(|m| m.line);
            out.push(
                "unused-local",
                ul.severity,
                l,
                Some(format!("member:block:{}/{}", b.name, name)),
                format!("{sec} member {name:?} is never used"),
            );
        }
    }
    let cx = &cfg.complexity;
    if cx.enabled {
        let m = block_metrics(b);
        if let Some(c) = m.cyclomatic
            && c > cx.max_cyclomatic
        {
            out.push(
                "complexity",
                cx.severity,
                b.location(),
                Some(format!("block:{}", b.name)),
                format!("cyclomatic complexity {c} > {}", cx.max_cyclomatic),
            );
        }
        if let Some(d) = m.max_nesting
            && d > cx.max_nesting
        {
            out.push(
                "complexity",
                cx.severity,
                b.location(),
                Some(format!("block:{}", b.name)),
                format!("nesting depth {d} > {}", cx.max_nesting),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_rules_parse() {
        let c = LintConfig::default();
        assert_eq!(c.version, 1);
        assert!(c.naming.kinds.contains_key("fb"));
    }

    #[test]
    fn styles_and_patterns() {
        assert!(NameStyle::Pascal.matches("Motor1"));
        assert!(!NameStyle::Pascal.matches("motor"));
        assert!(NameStyle::Camel.matches("motorOn"));
        assert!(NameStyle::Snake.matches("motor_on"));
        assert!(NameStyle::UpperSnake.matches("MAX_SPEED"));
        assert!(!NameStyle::Identifier.matches("a b"));
        let p = NamePattern {
            prefix: Some("FB_".into()),
            suffix: None,
            style: NameStyle::Pascal,
            max_len: Some(10),
        };
        assert_eq!(p.check("FB_Motor"), None);
        assert!(p.check("Motor").unwrap().contains("start with"));
        assert!(p.check("FB_motor").unwrap().contains("pascal"));
        assert!(p.check("FB_MotorVeryLong").unwrap().contains("longer"));
    }

    #[test]
    fn unknown_kind_and_fields_are_rejected() {
        let mut s = DEFAULT_RULES_TOML.to_string();
        s.push_str("\n[naming.kinds.bogus]\nstyle = \"any\"\n");
        assert!(LintConfig::from_toml(&s).unwrap_err().contains("bogus"));
        let s = DEFAULT_RULES_TOML.replace("max_instructions", "max_instrs");
        assert!(LintConfig::from_toml(&s).is_err());
    }
}
