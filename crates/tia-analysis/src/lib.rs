//! tia-analysis — static analysis over TIA Portal export sets (SPEC §6.3, §6.4; ADR-0013).
//! Pure Rust, no Siemens types, builds and tests on Linux; never touches the Openness thread.
//!
//! Input: a directory of exports (SimaticML `.xml`, SCL sources `.scl`, SIMATIC SD `.s7dcl`, tag
//! lists `*.tags.json` as returned by `tags.list_tags`), loaded into a [`Project`] by [`Loader`]
//! (parallel, cached by content hash). Readers implement [`SourceDoc`], so another IR (the
//! `tia-ir` SimaticML IR) can feed the same model through an adapter.
//!
//! - [`Analysis`]: symbol table, `find_references`, call graph, read/write map, unused objects,
//!   duplicates, metrics, lint, `explain`, rename planning.
//! - [`diff_projects`]: semantic diff of two export sets.
//!
//! Modules: [`lex`] (SCL/SD tokens), [`body`] (statement/rung facts), [`source`] (SCL + SD
//! readers), [`xml`] (SimaticML reader), [`tags`], [`load`], [`index`] (resolution), [`analysis`],
//! [`lint`], [`explain`](mod@explain), [`diff`], [`rename`].

pub mod analysis;
pub mod body;
pub mod diff;
pub mod explain;
pub mod index;
pub mod lex;
pub mod lines;
pub mod lint;
mod lint_logic;
pub mod load;
pub mod model;
pub mod rename;
pub mod source;
pub mod summary;
pub mod tag_table;
pub mod tags;
pub mod xml;

pub use analysis::{
    BlockMetrics, BlockRw, CallEdge, CallGraph, CallNode, DuplicateGroup, OperandRw, RwMap, RwSite, Unused,
    UnusedItem, block_metrics, fingerprints,
};
pub use diff::{
    BlockChange, Change, DiffSummary, FieldChange, MemberChange, NetworkChange, OperandChange, ProjectDiff,
    TagChange, UdtChange, diff_block, diff_projects,
};
pub use explain::{BlockDigest, EXPLAIN_SCHEMA_ID, explain_schema};
pub use index::{Index, OwnerKind, RefKind, Reference, ResolvedCall, Symbol, SymbolInfo, Use};
pub use lines::LineSpec;
pub use lint::{DEFAULT_RULES_TOML, Finding, LOGIC_RULES, LintConfig, LintProfile, Severity, rule_category};
pub use load::{LoadError, Loader, detect_format, parse_document};
pub use model::{
    Access, AccessKind, Block, BlockKind, Location, Member, Network, Project, SourceDoc, SourceFile,
    SourceFormat, Tag, TagTable, Udt, Unit,
};
pub use rename::{AffectedUnit, RenamePlan, TextEdit, Unreachable, WorkerOp, apply_edits};
pub use summary::{
    BlockSummary, ItemChange, LineSummary, MemberSummary, NetworkSummary, ObjectChange, SummaryLimits,
    Version, summarize,
};

/// Analyses over one resolved project.
pub struct Analysis<'p> {
    /// Resolved index (symbols, references, uses, calls).
    pub index: Index<'p>,
}

impl<'p> Analysis<'p> {
    /// Resolves `project` (blocks in parallel).
    pub fn new(project: &'p Project) -> Self {
        Self {
            index: Index::build(project),
        }
    }

    /// The project.
    pub fn project(&self) -> &'p Project {
        self.index.project
    }

    /// Symbol table.
    pub fn symbols(&self) -> &[SymbolInfo] {
        &self.index.symbols
    }

    /// Finds a symbol by id (`tag:X`, `block:X`, `udt:X`, `member:block:B/a.b`) or by plain name
    /// (tag, then block, then UDT).
    pub fn symbol(&self, s: &str) -> Option<Symbol> {
        if let Some(sym) = Symbol::parse(s) {
            return Some(sym);
        }
        let p = self.project();
        let s = s.trim().trim_matches('"');
        if let Some((_, t)) = p.tag(s) {
            return Some(Symbol::Tag { name: t.name.clone() });
        }
        if let Some(b) = p.block(s) {
            return Some(Symbol::Block { name: b.name.clone() });
        }
        p.udt(s).map(|u| Symbol::Udt { name: u.name.clone() })
    }

    /// Every reference to `symbol`, sorted by location.
    pub fn find_references(&self, symbol: &Symbol) -> Vec<Reference> {
        self.index.references(symbol).into_iter().cloned().collect()
    }

    /// Call graph with depth and cycles.
    pub fn call_graph(&self) -> CallGraph {
        analysis::call_graph(&self.index)
    }

    /// Read/write map per global operand and per block.
    pub fn rw_map(&self) -> RwMap {
        analysis::rw_map(&self.index)
    }

    /// Unused blocks, tags, instance DBs, UDTs; blocks unreachable from OBs.
    pub fn unused(&self) -> Unused {
        analysis::unused(&self.index, &self.call_graph())
    }

    /// Duplicate networks (at least `min_instructions` instructions).
    pub fn duplicates(&self, min_instructions: usize) -> Vec<DuplicateGroup> {
        analysis::duplicates(&self.index, min_instructions)
    }

    /// Metrics of every code block.
    pub fn metrics(&self) -> Vec<BlockMetrics> {
        analysis::metrics(&self.index)
    }

    /// Lint findings.
    pub fn lint(&self, cfg: &LintConfig) -> Vec<Finding> {
        lint::lint(&self.index, cfg)
    }

    /// Structured digest of a block.
    pub fn explain(&self, block: &str) -> Option<BlockDigest> {
        explain::explain(&self.index, block)
    }

    /// Rename plan for `symbol`.
    pub fn plan_rename(&self, symbol: &Symbol, new_name: &str) -> RenamePlan {
        rename::plan_rename(&self.index, symbol, new_name)
    }
}
