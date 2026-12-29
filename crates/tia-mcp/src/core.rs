//! The per-call policy flow (`docs/mcp-design.md` "Policy flow per call") and the routing of
//! tool actions to worker methods.

use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use serde::Serialize;
use serde_json::{Value, json};
use tia_policy::{AuditEntry, AuditLog, Mode, PathGuard, TokenContext, TokenStore, decide_in};
use tia_protocol::methods::rpc;
use tia_protocol::{
    BlockExportParams, BlocksListParams, CapabilityStatus, CompileParams, CreateProjectParams,
    CreateTagParams, DeleteTagParams, DeleteTagsBulkParams, Diagnostic, DisconnectClose, EmptyParams,
    Envelope, ErrorCode, ExportFormat, GetAttributesParams, LaunchParams, ListChildrenParams, ListTagsParams,
    Meta, ObjectPath, OpenProjectParams, Page, PathParams, PlcParams, RetrieveArchiveParams, RpcMethod,
    SafetyClass, SaveParams, TagUsagesParams, TreeParams, XrefSource,
};
use tia_supervisor::{WorkerConnection, WorkerConnectionExt};

use crate::catalog::{self, ActionSpec};
use crate::config::Config;
use crate::exports::{self, ExportStore};
use crate::respond::{ToolError, ToolOutput, ToolResult, to_envelope};
use crate::tools::{
    BlocksArgs, CodeArgs, HwArgs, LibArgs, ObjectArgs, ParseError, ProjectArgs, SessionArgs, TagsArgs,
    ToolCall,
};
use crate::workcopy::{MAX_BULK_NAMES, WorkState, needs_working_copy, takes_snapshot};
use crate::worker::{WorkerFactory, WorkerSlot};

/// Upper bound of the serialized arguments of one tool call; larger calls fail with
/// `VALIDATION_FAILED` before any parsing, worker call or audit of their content.
pub const MAX_ARGS_BYTES: usize = 4 * 1024 * 1024;
/// Maximum length of one incoming MCP line on stdio (rmcp discards longer lines and answers
/// `Invalid request`; the connection stays open).
pub const MAX_LINE_BYTES: usize = 64 * 1024 * 1024;
/// Maximum characters of a schema error message echoed in an envelope.
const MAX_PARSE_MESSAGE_CHARS: usize = 400;

/// Shared server state.
pub struct Core {
    pub(crate) cfg: Config,
    pub(crate) worker: WorkerSlot,
    pub(crate) exports: ExportStore,
    audit: Option<AuditLog>,
    pub(crate) tokens: TokenStore,
    pub(crate) roots_guard: PathGuard,
    /// Working copies and automatic snapshots (ADR-0010); also serializes writes.
    pub(crate) work: tokio::sync::Mutex<WorkState>,
    /// Hardware plans of this session (`tia_hw(action=plan)`), bounded.
    pub(crate) hw_plans: std::sync::Mutex<crate::hw_plan::PlanStore>,
    /// `tia_code` export sets, snapshot bindings and rename plans (ADR-0014).
    pub(crate) code: std::sync::Mutex<crate::code::CodeState>,
    /// Serializes export-set builds.
    pub(crate) code_build: tokio::sync::Mutex<()>,
    /// Parse cache by content hash, shared by every export set.
    pub(crate) code_loader: Arc<tia_analysis::Loader>,
    /// Counter for import scratch files.
    pub(crate) code_seq: std::sync::atomic::AtomicU64,
    pub(crate) started: Instant,
    /// Call bookkeeping for the status channel of the control app (ADR-0024).
    pub(crate) activity: std::sync::Mutex<crate::status::Activity>,
    /// Whether the connected TIA Portal has a user interface (from launch / attach / status; None = unknown).
    pub(crate) ui_session: std::sync::Mutex<Option<bool>>,
    /// Stop requests and the stopping phase (ADR-0027).
    pub(crate) lifetime: crate::lifetime::Lifetime,
    /// Permission mode and online targets, changeable by a person while the server runs (ADR-0029).
    pub(crate) policy: std::sync::Mutex<crate::policy_live::LivePolicy>,
    /// Policy changes not told to the agent yet (warning `POLICY_CHANGED` of the next response).
    pub(crate) policy_notices: std::sync::Mutex<Vec<String>>,
    /// The detached `tia_session(action=retrieve_archive)` of this session, if any (`retrieve_job.rs`).
    pub(crate) retrieve: std::sync::Mutex<Option<crate::retrieve_job::RetrieveJob>>,
    /// Calls that may have changed the project (call_hints.rs): voids recent project hash checks.
    pub(crate) write_epoch: std::sync::atomic::AtomicU64,
    /// Object paths of recent listings, for the suggestions of a `NOT_FOUND` (call_hints.rs).
    pub(crate) recent_paths: std::sync::Mutex<crate::call_hints::RecentPaths>,
}

impl Core {
    pub fn new(cfg: Config, factory: Box<dyn WorkerFactory>) -> anyhow::Result<Core> {
        let roots_guard = PathGuard::new(cfg.allowed_roots.clone())
            .map_err(|d| anyhow::anyhow!("invalid --allowed-root / data dir: {}", d.message))?;
        let exports = ExportStore::new(cfg.export_dir.clone()).map_err(|e| anyhow::anyhow!(e.message))?;
        let audit = match AuditLog::open(cfg.audit_path()) {
            Ok(a) => Some(a),
            Err(e) => {
                tracing::error!("cannot open the audit log {}: {e}", cfg.audit_path().display());
                None
            }
        };
        Ok(Core {
            worker: WorkerSlot::new(factory),
            exports,
            audit,
            tokens: TokenStore::new(),
            roots_guard,
            work: tokio::sync::Mutex::new(WorkState::default()),
            hw_plans: std::sync::Mutex::new(crate::hw_plan::PlanStore::default()),
            code: std::sync::Mutex::new(crate::code::CodeState::default()),
            code_build: tokio::sync::Mutex::new(()),
            code_loader: Arc::new(tia_analysis::Loader::new()),
            code_seq: std::sync::atomic::AtomicU64::new(0),
            started: Instant::now(),
            activity: std::sync::Mutex::new(crate::status::Activity::default()),
            ui_session: std::sync::Mutex::new(None),
            lifetime: crate::lifetime::Lifetime::default(),
            policy: std::sync::Mutex::new(cfg.live_policy()),
            policy_notices: std::sync::Mutex::new(Vec::new()),
            retrieve: std::sync::Mutex::new(None),
            write_epoch: std::sync::atomic::AtomicU64::new(0),
            recent_paths: std::sync::Mutex::new(crate::call_hints::RecentPaths::default()),
            cfg,
        })
    }

    pub fn config(&self) -> &Config {
        &self.cfg
    }

    pub fn exports(&self) -> &ExportStore {
        &self.exports
    }

    /// The permission mode in force: that of the running call (one policy per call), else the live one
    /// (ADR-0029).
    pub fn mode(&self) -> Mode {
        self.policy().mode
    }

    /// Mode and online targets in force (see [`Core::mode`]).
    pub fn policy(&self) -> crate::policy_live::Policy {
        crate::policy_live::CALL_POLICY
            .try_with(Clone::clone)
            .unwrap_or_else(|_| self.live_policy().current().clone())
    }

    pub(crate) fn live_policy(&self) -> std::sync::MutexGuard<'_, crate::policy_live::LivePolicy> {
        self.policy
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Apply what a person changed (ADR-0029): the configuration file (when it changed) and a per-server
    /// request (`<status dir>\<pid>.mode`). Called by the status publisher every second. Returns the
    /// changes applied.
    pub fn poll_policy(&self, status_dir: &Path) -> Vec<crate::policy_live::Change> {
        let now = crate::status::now_ms();
        let mut changes = Vec::new();
        let request = crate::user_config::take_request(status_dir, std::process::id());
        {
            let mut live = self.live_policy();
            if let Some(c) = live.poll_config(now) {
                changes.push(c);
            }
            match request {
                Some(Ok(r)) => changes.extend(live.apply_request(&r, now)),
                Some(Err(e)) => tracing::warn!("per-server mode request ignored: {e}"),
                None => {}
            }
        }
        for c in &changes {
            self.policy_changed(c);
        }
        changes
    }

    /// Log, audit, revoke tokens when the policy was lowered, and tell the agent with its next response.
    fn policy_changed(&self, c: &crate::policy_live::Change) {
        let msg = c.message();
        if c.revokes_tokens() {
            let n = self.tokens.revoke_all();
            tracing::warn!(revoked_tokens = n, "{msg}");
        } else {
            tracing::warn!("{msg}");
        }
        if let Some(audit) = &self.audit {
            let entry = AuditEntry {
                ts: AuditEntry::now_ts(),
                session_id: self.cfg.session_id.clone(),
                tool: "policy".to_owned(),
                action: "change".to_owned(),
                class: SafetyClass::R,
                target: None,
                ok: true,
                error_code: None,
                elapsed_ms: 0,
                args: json!({
                    "by": c.by,
                    "mode": {"before": c.before.mode, "after": c.after.mode, "source": c.after.mode_source},
                    "online_targets": {"before": c.before.targets(), "after": c.after.targets(), "source": c.after.targets_source},
                    "tokens_revoked": c.revokes_tokens(),
                }),
                snapshot_id: None,
            };
            if let Err(e) = audit.record(entry) {
                tracing::error!("audit log write failed: {e}");
            }
        }
        self.policy_notices
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(msg);
    }

    /// Stop requests and the stopping phase (ADR-0027).
    pub fn lifetime(&self) -> &crate::lifetime::Lifetime {
        &self.lifetime
    }

    pub async fn shutdown(&self) {
        self.worker.shutdown().await;
    }

    /// Run one tool call. Never panics and never fails: every outcome is an envelope. Panics in
    /// the handler are caught (the handler runs as its own task) and mapped to `INTERNAL`.
    pub async fn call(self: &Arc<Self>, tool: String, args: Value) -> Envelope {
        let start = Instant::now();
        let size = json_size(&args);
        if size > MAX_ARGS_BYTES {
            let err = ToolError::validation(format!(
                "the arguments are {size} bytes; at most {MAX_ARGS_BYTES} bytes are accepted per call"
            ))
            .with_hint("pass large content as a file inside an allowed root, or split the request");
            // Never keep (or audit) the oversized content itself.
            let mut reduced = serde_json::Map::new();
            if let Some(a) = args.get("action").and_then(Value::as_str) {
                reduced.insert("action".into(), json!(truncate(a, 64)));
            }
            reduced.insert(
                "_redacted".into(),
                json!(format!("<oversized arguments {size} bytes>")),
            );
            drop(args);
            return self
                .finish(&truncate(&tool, 64), &Value::Object(reduced), Err(err), start)
                .await;
        }
        // Status channel (ADR-0024): the call is in flight until the guard is finished or dropped.
        let status_call = crate::status::CallGuard::begin(self, &tool, &args);
        let me = self.clone();
        let (t, a) = (tool.clone(), args.clone());
        // The `backup` option (ADR-0020) is read by the large operations through a task-local.
        let choice = crate::direct::BackupChoice::from_args(&args);
        // ADR-0029: one policy for the whole call (a person may change it meanwhile).
        let policy = self.live_policy().current().clone();
        // Before and after: a project hash checked while this call runs is not trusted later (call_hints.rs).
        let may_change = crate::call_hints::may_change_project(&tool, &args);
        if may_change {
            self.bump_write_epoch();
        }
        let joined = tokio::spawn(async move {
            crate::policy_live::CALL_POLICY
                .scope(
                    policy,
                    crate::direct::BACKUP_CHOICE.scope(choice, async move { me.call_inner(&t, &a).await }),
                )
                .await
        })
        .await;
        let result = match joined {
            Ok(r) => r,
            Err(e) => {
                let what = if e.is_panic() {
                    "handler panicked"
                } else {
                    "handler was cancelled"
                };
                Err(ToolError::internal(what, &format!("{tool}: {e}")))
            }
        };
        if may_change {
            self.bump_write_epoch();
        }
        let result = crate::attach_hint::on_result(&tool, &args, result);
        let result = self.after_call(&tool, &args, result).await;
        let env = self.finish(&tool, &args, result, start).await;
        status_call.finish(&args, &env);
        env
    }

    async fn finish(&self, tool: &str, args: &Value, result: ToolResult, start: Instant) -> Envelope {
        let elapsed_ms = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
        let action = args
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let class = catalog::lookup(tool, &action).map_or(SafetyClass::R, |r| r.class);
        let snapshot_id = match &result {
            Ok(o) => o.snapshot_id.clone(),
            Err(e) => e.snapshot_id.clone(),
        };
        let mut env = to_envelope(result);
        // ADR-0029: tell the agent once that a person changed the mode / targets.
        let notices = std::mem::take(
            &mut *self
                .policy_notices
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        for message in notices {
            env.warnings.push(tia_protocol::Warning {
                code: "POLICY_CHANGED".into(),
                message,
            });
        }
        env.meta = Meta {
            tia_version: self.tia_version().await,
            session_id: Some(self.cfg.session_id.clone()),
            elapsed_ms,
            truncated: env.meta.truncated,
        };
        log_call(tool, &action, &env, elapsed_ms);
        if let Some(audit) = &self.audit {
            let entry = AuditEntry {
                ts: AuditEntry::now_ts(),
                session_id: self.cfg.session_id.clone(),
                tool: truncate(tool, 64),
                action: truncate(&action, 64),
                class,
                target: target_of(args),
                ok: env.ok,
                error_code: env.error.as_ref().map(|e| e.code),
                elapsed_ms,
                args: args.clone(),
                snapshot_id,
            };
            if let Err(e) = audit.record(entry) {
                tracing::error!("audit log write failed: {e}");
            }
        }
        env
    }

    pub(crate) async fn tia_version(&self) -> Option<String> {
        match self.worker.peek().await {
            Some(w) => w
                .hello()
                .map(|h| h.tia_version.clone())
                .or_else(|| self.cfg.tia_version.clone()),
            None => self.cfg.tia_version.clone(),
        }
    }

    async fn call_inner(&self, tool: &str, args: &Value) -> ToolResult {
        // 0. The server is stopping (ADR-0027): nothing may start the worker again.
        if let Some(reason) = self.lifetime.requested_now() {
            return Err(ToolError::new(
                ErrorCode::NotConnected,
                format!("tia-mcp is stopping ({})", reason.as_str()),
            )
            .with_hint("the server is shutting down; restart the MCP server in the client to continue"));
        }
        // 1. schema
        let mut call =
            ToolCall::parse(tool, args).map_err(|e| {
                match e {
            ParseError::UnknownTool(t) => {
                ToolError::validation(format!("unknown tool `{}`", truncate(&t, 64)))
                    .with_hint("call tools/list, or tia_server(action=list_actions)")
            }
            ParseError::Invalid(m) => ToolError::validation(format!(
                "invalid arguments for {tool}: {}",
                truncate_marked(&m, MAX_PARSE_MESSAGE_CHARS)
            ))
            .with_hint(crate::arg_hint::unknown_field_hint(tool, args, &m).unwrap_or_else(|| {
                format!("see the input schema of {tool} or tia_server(action=list_actions, tool=\"{tool}\")")
            })),
        }
            })?;
        // 2. catalog
        let action = args.get("action").and_then(Value::as_str).unwrap_or("");
        let row = catalog::lookup(tool, action).ok_or_else(|| {
            ToolError::internal("catalog lookup", &format!("no catalog row for {tool}.{action}"))
        })?;
        if row.is_local() {
            return self.local(row, &call).await;
        }
        // tia_session(status) replaces a dead worker (or, on request, any worker; ADR-0019). A busy
        // worker is kept and answered from what the server knows, without asking it.
        if let ToolCall::Session(SessionArgs::Status { restart, confirm }) = &call {
            let rec = self
                .worker
                .recover(*restart, *confirm)
                .await
                .map_err(ToolError::from)?;
            let w = self.worker.get().await.map_err(ToolError::from)?;
            // A detached retrieve (retrieve_job.rs) holds the Openness slot: answer from what the server knows.
            let retrieving = self.retrieve_running().filter(|_| !rec.restarted);
            let mut out = if w.state().is_busy() {
                crate::worker::busy_status(&w.state(), &self.worker.known_session())
            } else if let Some(job) = &retrieving {
                crate::retrieve_job::busy_status(job, &self.worker.known_session())
            } else {
                self.dispatch(&*w, row, call).await?
            };
            crate::worker::annotate_status(&mut out, &rec, &w.state());
            if let Some(r) = self.retrieve_status()
                && let Value::Object(m) = &mut out.data
            {
                m.insert("retrieve".into(), r);
            }
            self.status_extras(&mut out.data).await;
            self.note_ui(&out.data);
            return Ok(out);
        }
        // A detached retrieve runs (retrieve_job.rs): every other call to the worker would only queue behind it.
        if let Some(job) = self.retrieve_running()
            && !matches!(call, ToolCall::Session(SessionArgs::RetrieveArchive { .. }))
        {
            return Err(self.retrieve_busy_error(&job));
        }
        let (w, restarted) = self.worker.get_or_restart().await.map_err(ToolError::from)?;
        // 3. capability
        let mut warnings = Vec::new();
        if restarted {
            warnings.push(tia_protocol::Warning {
                code: "WORKER_RESTARTED".into(),
                message: "the previous worker process had exited; a new worker was started \
                          (its TIA Portal connection and open project are gone)"
                    .into(),
            });
        }
        check_capability(&*w, row, &mut warnings)?;
        // 4. permission decision (promote without confirm only shows the diff: a W-level check)
        let preview = matches!(call, ToolCall::Session(SessionArgs::Promote { confirm: false }));
        // ADR-0020: in edit strategy direct an overwrite (`overwrite:true`) is destructive (class X).
        let overwrite = args.get("overwrite").and_then(Value::as_bool).unwrap_or(false);
        let dry = args.get("dry_run").and_then(Value::as_bool).unwrap_or(false);
        let class = if preview {
            SafetyClass::W
        } else {
            self.cfg.edit_strategy.effective_class(row.class, overwrite, dry)
        };
        // Online targets: mode and allowlist before the token is looked at (ADR-0016).
        self.online_pre_gate(&call)?;
        // tia_object(action=invoke) decides on the class of the resolved member (m6.rs).
        if !matches!(call, ToolCall::Object(ObjectArgs::Invoke { .. })) {
            self.decide(row, class, args, &*w).await?;
        }
        // 5. path safety; group names and a find_usages without table resolved to full paths.
        self.guard_paths(&mut call)?;
        // ADR-0030: input files (allowed roots) become the text arguments.
        self.load_input_files(&mut call)?;
        self.resolve_names(&*w, &mut call).await?;
        if let ToolCall::Tags(TagsArgs::DeleteTagsBulk { names, .. }) = &call
            && (names.is_empty() || names.len() > MAX_BULK_NAMES)
        {
            return Err(ToolError::validation(format!(
                "names must list 1 to {MAX_BULK_NAMES} tags, got {}",
                names.len()
            )));
        }
        // ADR-0020: the working-copy actions belong to edit strategy copy.
        if self.is_direct()
            && let ToolCall::Session(
                SessionArgs::Rollback { .. } | SessionArgs::Promote { .. } | SessionArgs::Discard { .. },
            ) = &call
        {
            return Err(ToolError::validation(format!(
                "tia_session(action={}) belongs to the working copy of edit strategy copy; this server runs edit \
                 strategy direct (writes change the open project)",
                row.action
            ))
            .with_hint(
                "undo with Edit > Undo (Ctrl+Z) in TIA Portal (one undo step per tia-mcp write), restore a temporary \
                 backup with tia_session(action=restore_backup), or close the project without saving \
                 (tia_session(action=close_project, discard=true)); the server is started with --edit-strategy copy \
                 for the working copy",
            ));
        }
        // Working-copy workflow actions (ADR-0010) and the other composite actions run their own steps.
        let flow = match &call {
            ToolCall::Session(SessionArgs::ListBackups {}) => Some(self.list_backups(&*w).await),
            ToolCall::Session(SessionArgs::RestoreBackup { backup_id, .. }) => {
                Some(self.restore_backup(&*w, backup_id.clone()).await)
            }
            ToolCall::Session(SessionArgs::Rollback { snapshot_id, .. }) => {
                Some(self.rollback(&*w, snapshot_id.clone()).await)
            }
            ToolCall::Session(SessionArgs::Promote { confirm }) => Some(self.promote(&*w, *confirm).await),
            ToolCall::Session(SessionArgs::Discard { .. }) => Some(self.discard(&*w).await),
            ToolCall::Hw(HwArgs::Apply { plan_id, confirm }) => {
                Some(self.hw_apply(&*w, plan_id, *confirm).await)
            }
            ToolCall::Blocks(BlocksArgs::LadCheckTia {
                plc,
                group,
                document,
                resources,
                ..
            }) => Some(
                self.lad_check_tia(&*w, plc, group.as_ref(), document, resources.as_deref())
                    .await,
            ),
            ToolCall::Blocks(BlocksArgs::PatchNetwork {
                path,
                network,
                network_title,
                op,
                text,
                title,
                comment,
                culture,
                dry_run,
                ..
            }) => {
                let texts = crate::sd_write::InlineTexts {
                    networks: if title.is_some() || comment.is_some() {
                        vec![crate::sd_write::NetworkTextArg {
                            network: 0,
                            title: title.clone(),
                            comment: comment.clone(),
                        }]
                    } else {
                        Vec::new()
                    },
                    culture: culture.clone(),
                    ..Default::default()
                };
                Some(
                    self.patch_network(
                        &*w,
                        path,
                        *network,
                        network_title.as_deref(),
                        *op,
                        (!text.is_empty()).then_some(text.as_str()),
                        texts,
                        *dry_run,
                    )
                    .await,
                )
            }
            ToolCall::Code(CodeArgs::Patch { path, ops, dry_run }) => {
                Some(self.code_patch(&*w, path, ops, *dry_run).await)
            }
            ToolCall::Code(CodeArgs::Apply { plan_id, confirm }) => {
                Some(self.code_apply(&*w, plan_id, *confirm).await)
            }
            ToolCall::Online(a) => Some(self.online(&*w, a.clone()).await),
            ToolCall::Session(SessionArgs::ShowChanges { paths, limit, focus }) => {
                Some(self.show_changes(&*w, paths.clone(), *limit, *focus).await)
            }
            // Detached with a bounded wait and without the write lock, so status stays answerable (field log
            // 2026-12-15: 283 s without an answer); its bookkeeping runs in its task (retrieve_job.rs).
            ToolCall::Session(SessionArgs::RetrieveArchive {
                archive,
                target_dir,
                upgrade,
                dry_run: false,
            }) => Some(
                self.retrieve_detached(
                    &*w,
                    RetrieveArchiveParams {
                        archive: archive.clone(),
                        target_dir: target_dir.clone(),
                        upgrade: *upgrade,
                        dry_run: false,
                    },
                )
                .await,
            ),
            ToolCall::Object(a @ ObjectArgs::Invoke { .. }) => {
                Some(self.object_invoke(&*w, a.clone(), args).await)
            }
            _ => None,
        };
        if let Some(r) = flow {
            let mut out = r?;
            if matches!(row.class, SafetyClass::W | SafetyClass::X)
                && !args.get("dry_run").and_then(Value::as_bool).unwrap_or(false)
            {
                if self.is_direct() && row.tool != "tia_session" {
                    mark_unsaved(&mut out);
                }
                self.note_write(row, args, &out.data).await;
                if row.class == SafetyClass::W {
                    self.auto_show(&*w, row, args, &mut out).await;
                }
            }
            out.warnings.extend(warnings);
            let (data, truncated) =
                exports::bound_data(&self.exports, &format!("{}-{}", row.tool, row.action), out.data)?;
            out.data = data;
            if truncated {
                out.truncated = true;
                out.next_hints.push(
                    "the data was stored as an export file: process data.export.file_path with a script, or read it with resources/read or tia_exports(action=read)".into(),
                );
            }
            return Ok(out);
        }
        let dry_run = args.get("dry_run").and_then(Value::as_bool).unwrap_or(false);
        let session_action = match &call {
            ToolCall::Session(_) => Some(row.action),
            _ => None,
        };
        // 6. writes: referenced-tag check, working copy, snapshot — under the work lock, which also
        // serializes writes.
        let mut work = if matches!(row.class, SafetyClass::W | SafetyClass::X) {
            Some(self.work.lock().await)
        } else {
            None
        };
        let mut snapshot = None;
        let mut backup: Option<String> = None;
        let mut project_key = None;
        let mut created = None;
        let mut forced = Vec::new();
        if let Some(st) = work.as_deref_mut() {
            if let Some((table, names, force, confirm)) = tag_delete_of(&call) {
                forced = self.check_tag_usages(&*w, &table, &names, force, confirm).await?;
            }
            if !dry_run && needs_working_copy(row) && self.is_direct() {
                // ADR-0020: no working copy and no snapshot per write (the worker's transaction makes
                // the call one TIA undo step); a temporary backup before a large operation only.
                if let Some(size) = dispatch_size(&call) {
                    let label = format!(
                        "{}.{} {}",
                        row.tool,
                        row.action,
                        target_of(args).unwrap_or_default()
                    );
                    backup = self.backup_if_needed(&*w, st, size, &label).await?;
                }
            } else if !dry_run && needs_working_copy(row) {
                let (key, info) = self.ensure_working_copy(&*w, st).await?;
                created = info;
                if takes_snapshot(row)
                    && let Some(k) = &key
                {
                    let supported = w
                        .hello()
                        .and_then(|h| h.capabilities.get("snapshot"))
                        .is_none_or(|c| c.status != CapabilityStatus::Unsupported);
                    if supported {
                        let label = format!(
                            "{}.{} {}",
                            row.tool,
                            row.action,
                            target_of(args).unwrap_or_default()
                        );
                        let id = self.auto_snapshot(&*w, st, k, label).await.map_err(|mut e| {
                            e.message = format!(
                                "snapshot before the write failed (nothing was changed): {}",
                                e.message
                            );
                            e
                        })?;
                        snapshot = Some(id);
                    } else if row.class == SafetyClass::X {
                        return Err(ToolError::new(
                            ErrorCode::UnsupportedOnVersion,
                            "destructive actions need a snapshot first, and this worker cannot take snapshots",
                        )
                        .with_hint("see tia_server(action=get_capabilities), capability `snapshot`"));
                    } else {
                        warnings.push(tia_protocol::Warning {
                            code: "NO_SNAPSHOT".into(),
                            message:
                                "this worker cannot take snapshots: the write is not undoable by rollback"
                                    .into(),
                        });
                    }
                }
                project_key = key;
            }
        }
        // "Where it changed" (ADR-0018): the targets of a block write, exported before it.
        let probe = if dry_run {
            None
        } else {
            self.changes_before(&*w, &call).await
        };
        // 7. call
        let mut out = match self.dispatch(&*w, row, call).await {
            Ok(o) => o,
            Err(mut e) => {
                if let Some(id) = &backup
                    && e.hint.is_none()
                {
                    e.hint = Some(format!(
                        "the call failed (the worker rolled back its transaction); backup {id} taken before it: \
                         tia_session(action=restore_backup, backup_id=\"{id}\", confirm=true) restores it"
                    ));
                }
                if let Some(id) = &snapshot {
                    e.snapshot_id = Some(id.clone());
                    if e.hint.is_none() {
                        e.hint = Some(format!(
                            "the state before this call is snapshot {id}: tia_session(action=rollback, \
                             snapshot_id=\"{id}\", confirm=true) restores it"
                        ));
                    }
                }
                return Err(e);
            }
        };
        if let Some(st) = work.as_deref_mut()
            && !dry_run
        {
            Self::count_write(st, project_key.as_deref());
            if let Some(p) = crate::editor::removed_path(row, args) {
                st.forget_touched(&p);
            }
            st.record_touched(crate::editor::touched_paths(row, args, &out.data));
        }
        drop(work);
        if !dry_run && row.class == SafetyClass::W {
            self.attach_changes(&*w, probe, row, args, &mut out).await;
            self.auto_show(&*w, row, args, &mut out).await;
        }
        if let Some(action) = session_action
            && !dry_run
        {
            self.after_session_action(action, &mut out).await;
            match action {
                "launch" | "attach" => self.note_ui(&out.data),
                "disconnect" => self.set_ui(None),
                _ => {}
            }
        }
        out.warnings.extend(warnings);
        // Session actions (save, close, restore_backup, ...) report their own save state: a save
        // leaves the project saved, so it must not be marked unsaved here.
        if self.is_direct()
            && !dry_run
            && row.tool == "tia_session"
            && row.action == "save"
            && let Value::Object(m) = &mut out.data
        {
            m.insert("unsaved_changes".into(), json!(false));
        }
        if self.is_direct() && !dry_run && needs_working_copy(row) && row.tool != "tia_session" {
            mark_unsaved(&mut out);
            if let Some(id) = &backup {
                out.data["backup_id"] = json!(id);
                out.next_hints.push(format!(
                    "backup {id} was taken before: tia_session(action=restore_backup, backup_id=\"{id}\", \
                     confirm=true) restores it"
                ));
            }
        }
        if let Value::Object(m) = &mut out.data {
            if let Some(id) = &snapshot {
                m.insert("snapshot_id".into(), json!(id));
            }
            if let Some(info) = created {
                let wc = info["working_copy"].as_str().unwrap_or_default().to_owned();
                m.insert("working_copy".into(), info);
                out.next_hints.push(format!(
                    "this write went to the working copy {wc}; the original stays untouched until \
                     tia_session(action=promote) (or action=discard drops the copy)"
                ));
            }
            if !forced.is_empty() {
                m.insert("forced_usages".into(), json!(forced));
                out.warnings.push(tia_protocol::Warning {
                    code: "FORCED_DELETE".into(),
                    message: "deleted although the tag(s) are referenced or their usages are unknown (force)"
                        .into(),
                });
            }
            if dry_run {
                m.insert("dry_run".into(), json!(true));
            }
        }
        out.snapshot_id = snapshot;
        // Bounded output.
        let (data, truncated) =
            exports::bound_data(&self.exports, &format!("{}-{}", row.tool, row.action), out.data)?;
        out.data = data;
        if truncated {
            out.truncated = true;
            out.next_hints.push(
                "the data was stored as an export file: process data.export.file_path with a script, or read it with resources/read or tia_exports(action=read)"
                    .into(),
            );
        }
        Ok(out)
    }

    pub(crate) async fn decide(
        &self,
        row: &ActionSpec,
        class: SafetyClass,
        args: &Value,
        w: &dyn WorkerConnection,
    ) -> Result<(), ToolError> {
        let confirm = args.get("confirm").and_then(Value::as_bool).unwrap_or(false);
        let token = args.get("token").and_then(Value::as_str);
        let (action, target, binds_project) = crate::online::token_binding(row.tool, row.action, args);
        // The project hash binds class-D tokens (not those of a simulator); only fetched when needed.
        let hash = if class == SafetyClass::D && token.is_some() && self.mode() == Mode::Online {
            self.token_hash(w, binds_project).await?
        } else {
            String::new()
        };
        let ctx = TokenContext {
            store: &self.tokens,
            action: &action,
            target: &target,
            project_hash: &hash,
        };
        decide_in(self.cfg.edit_strategy, self.mode(), class, confirm, token, &ctx)
            .map_err(ToolError::from)
            .map_err(|e| {
                self.explain_mode(
                    e,
                    if class == SafetyClass::D {
                        Mode::Online
                    } else {
                        Mode::Edit
                    },
                )
            })
    }

    fn guard_paths(&self, call: &mut ToolCall) -> Result<(), ToolError> {
        let guard = |p: &str| -> Result<String, ToolError> {
            let checked = self.check_path(Path::new(p))?;
            Ok(checked.to_string_lossy().into_owned())
        };
        match call {
            ToolCall::Session(SessionArgs::OpenProject { path }) => *path = guard(path)?,
            ToolCall::Session(SessionArgs::CreateProject { dir, name, .. }) => {
                *dir = guard(dir)?;
                // TIA creates `<dir>\<name>\`: that folder must be allowed too (ADR-0029: never
                // `<data dir>\config.toml` or the status folder).
                guard(&Path::new(dir.as_str()).join(name.as_str()).to_string_lossy())?;
            }
            ToolCall::Session(SessionArgs::RetrieveArchive {
                archive, target_dir, ..
            }) => {
                *archive = guard(archive)?;
                *target_dir = guard(target_dir)?;
            }
            ToolCall::Hw(
                HwArgs::ImportAml { path: Some(p), .. } | HwArgs::ImportHwdYaml { path: Some(p), .. },
            ) => *p = guard(p)?,
            ToolCall::Lib(LibArgs::OpenGlobal { file: Some(p), .. }) => *p = guard(p)?,
            _ => {}
        }
        Ok(())
    }

    /// Map an action onto worker methods and shape the result.
    async fn dispatch(&self, w: &dyn WorkerConnection, row: &ActionSpec, call: ToolCall) -> ToolResult {
        match call {
            ToolCall::Session(a) => self.session(w, a).await,
            ToolCall::Project(a) => self.project(w, a).await,
            ToolCall::Blocks(a) => self.blocks(w, a).await,
            ToolCall::Tags(
                a @ (TagsArgs::CreateTable { .. }
                | TagsArgs::ListConstants { .. }
                | TagsArgs::CreateConstant { .. }
                | TagsArgs::DeleteConstant { .. }),
            ) => self.tags_m6(w, a).await,
            ToolCall::Tags(
                a @ (TagsArgs::CreateTagsBulk { .. }
                | TagsArgs::SetTag { .. }
                | TagsArgs::SetTagsBulk { .. }
                | TagsArgs::RenameTag { .. }
                | TagsArgs::ExportTable { .. }
                | TagsArgs::ImportTable { .. }),
            ) => self.tags_more(w, a).await,
            ToolCall::Tags(a) => tags(w, a).await,
            ToolCall::Udt(a) => self.udt(w, a).await,
            ToolCall::Db(a) => self.db(w, a).await,
            ToolCall::Lib(a) => self.lib(w, a).await,
            ToolCall::Object(a @ ObjectArgs::SetAttributes { .. }) => self.object_set(w, a).await,
            ToolCall::Object(a) => object(w, a).await,
            ToolCall::Hw(a) => self.hw(w, a).await,
            ToolCall::Code(a) => self.code(w, a).await,
            ToolCall::Plcsim(a) => self.plcsim(w, a).await,
            ToolCall::Server(_) | ToolCall::Exports(_) | ToolCall::Online(_) => Err(ToolError::internal(
                "dispatch",
                &format!("{}.{} is local", row.tool, row.action),
            )),
        }
    }

    async fn session(&self, w: &dyn WorkerConnection, a: SessionArgs) -> ToolResult {
        let v = match a {
            SessionArgs::Launch { ui } => {
                // ADR-0027 amendment 2026-12-10: propose attach when a TIA Portal with UI already runs.
                let before = crate::attach_hint::running_ui(w).await;
                let st = rpc_call::<rpc::SessionLaunch>(w, &LaunchParams { ui }).await?;
                return Ok(crate::attach_hint::launch_output(to_value(st), &before));
            }
            SessionArgs::Attach { pid, timeout_s } => to_value(
                rpc_call::<rpc::SessionAttach>(w, &tia_protocol::AttachParams { pid, timeout_s }).await?,
            ),
            SessionArgs::ListRunning {} => {
                to_value(rpc_call::<rpc::SessionListRunning>(w, &EmptyParams {}).await?)
            }
            SessionArgs::CreateProject { dir, name, dry_run } => to_value(
                rpc_call::<rpc::SessionCreateProject>(w, &CreateProjectParams { dir, name, dry_run }).await?,
            ),
            SessionArgs::RetrieveArchive {
                archive,
                target_dir,
                upgrade,
                dry_run,
            } => {
                let p = RetrieveArchiveParams {
                    archive,
                    target_dir,
                    upgrade,
                    dry_run,
                };
                if !dry_run {
                    // Normally routed before the write lock (call_inner); same path when reached here.
                    return self.retrieve_detached(w, p).await;
                }
                let r = rpc_call::<rpc::SessionRetrieveArchive>(w, &p).await?;
                return Ok(ToolOutput::new(to_value(r)));
            }
            SessionArgs::OpenProject { path } => {
                let st = rpc_call::<rpc::SessionOpenProject>(w, &OpenProjectParams { path }).await?;
                return Ok(ToolOutput::new(to_value(st)).hint(
                    "call tia_project(action=tree) or tia_project(action=list_plc_software) to explore it",
                ));
            }
            SessionArgs::Save { dry_run } => {
                to_value(rpc_call::<rpc::SessionSave>(w, &SaveParams { dry_run }).await?)
            }
            SessionArgs::CloseProject { save, discard } => {
                let saved = self.close_guard(w, "close_project", save, discard).await?;
                let mut v = to_value(rpc_call::<rpc::SessionCloseProject>(w, &EmptyParams {}).await?);
                if saved {
                    v["saved"] = json!(true);
                }
                v
            }
            SessionArgs::Disconnect { save, discard } => {
                let saved = self.close_guard(w, "disconnect", save, discard).await?;
                let r = rpc_call::<rpc::SessionDisconnect>(w, &EmptyParams {}).await?;
                let pid = r.tia_pid.map_or_else(|| "?".to_owned(), |p| p.to_string());
                let warning = match r.closed {
                    Some(DisconnectClose::Forced) => Some(format!(
                        "TIA Portal pid {pid} did not exit after the project was closed and it was \
                         disposed; the worker terminated it"
                    )),
                    Some(DisconnectClose::Failed) => Some(format!(
                        "TIA Portal pid {pid} did not exit and could not be terminated; it is still running"
                    )),
                    _ => None,
                };
                let mut v = to_value(r);
                if saved {
                    v["saved"] = json!(true);
                }
                let out = ToolOutput::new(v);
                return Ok(match warning {
                    Some(m) => out.warn("TIA_NOT_CLOSED_CLEANLY", m),
                    None => out,
                });
            }
            SessionArgs::Status { .. } => {
                let st = rpc_call::<rpc::SessionStatusMethod>(w, &EmptyParams {}).await?;
                return Ok(session_status_output(st));
            }
            SessionArgs::ShowInEditor { path, view, focus } => {
                let r = rpc_call::<rpc::UiShowInEditor>(
                    w,
                    &tia_protocol::ShowInEditorParams { path, view, focus },
                )
                .await?;
                return Ok(self.show_in_editor_output(r).await);
            }
            SessionArgs::Rollback { .. }
            | SessionArgs::ListBackups {}
            | SessionArgs::RestoreBackup { .. }
            | SessionArgs::Promote { .. }
            | SessionArgs::Discard { .. }
            | SessionArgs::ShowChanges { .. } => {
                return Err(ToolError::internal(
                    "dispatch",
                    &"rollback / promote / discard / show_changes run before dispatch",
                ));
            }
        };
        Ok(ToolOutput::new(v))
    }

    async fn project(&self, w: &dyn WorkerConnection, a: ProjectArgs) -> ToolResult {
        match a {
            ProjectArgs::Tree {
                root,
                depth,
                cursor,
                limit,
            } => {
                let limit = Some(page(cursor.clone(), limit).effective_limit());
                let r = rpc_call::<rpc::ProjectTree>(
                    w,
                    &TreeParams {
                        root,
                        depth,
                        cursor,
                        limit,
                    },
                )
                .await?;
                Ok(with_more_hint(
                    ToolOutput::new(to_value(&r)),
                    r.next_cursor.is_some(),
                ))
            }
            ProjectArgs::Describe {} => {
                let st = rpc_call::<rpc::SessionStatusMethod>(w, &EmptyParams {}).await?;
                let Some(project) = st.project else {
                    return Err(match st.project_closed_in_tia {
                        Some(p) => ToolError::new(
                            ErrorCode::NoProjectOpen,
                            format!(
                                "no project is open: `{p}` was closed in TIA Portal (not through tia-mcp)"
                            ),
                        )
                        .with_hint(format!(
                            "tia_session(action=open_project, path={p}) opens it again"
                        )),
                        None => ToolError::new(ErrorCode::NoProjectOpen, "no project is open")
                            .with_hint("call tia_session(action=open_project) first"),
                    });
                };
                let hash = rpc_call::<rpc::ProjectHash>(w, &EmptyParams {}).await?.hash;
                let plcs = rpc_call::<rpc::ProjectListPlcSoftware>(w, &EmptyParams {})
                    .await?
                    .plcs;
                Ok(ToolOutput::new(json!({
                    "name": project.name,
                    "path": project.path,
                    "modified": project.modified,
                    "hash": hash,
                    "plcs": plcs,
                    "tia_version": w.hello().map(|h| h.tia_version.clone()),
                })))
            }
            ProjectArgs::ListDevices { cursor, limit } => {
                let r = rpc_call::<rpc::ProjectListDevices>(w, &EmptyParams {}).await?;
                local_page("devices", &r.devices, cursor, limit)
            }
            ProjectArgs::ListPlcSoftware { cursor, limit } => {
                let r = rpc_call::<rpc::ProjectListPlcSoftware>(w, &EmptyParams {}).await?;
                local_page("plcs", &r.plcs, cursor, limit)
            }
        }
    }

    async fn blocks(&self, w: &dyn WorkerConnection, a: BlocksArgs) -> ToolResult {
        let export = |path: ObjectPath, format: ExportFormat| async move {
            let r = rpc_call::<rpc::BlocksExport>(
                w,
                &BlockExportParams {
                    path: path.clone(),
                    format,
                },
            )
            .await?;
            let entry = self.exports.register_worker_ref(&r)?;
            Ok(ToolOutput::new(json!({
                "object": path,
                "format": format,
                "export_id": entry.export_id,
                "uri": entry.uri,
                "bytes": entry.bytes,
                "sha256": entry.sha256,
                "media_type": entry.media_type,
            }))
            .hint(format!(
                "read it with resources/read {} or tia_exports(action=read, export_id=\"{}\")",
                entry.uri, entry.export_id
            )))
        };
        match a {
            BlocksArgs::List {
                plc,
                group,
                cursor,
                limit,
            } => {
                let limit = Some(page(cursor.clone(), limit).effective_limit());
                let r = rpc_call::<rpc::BlocksList>(
                    w,
                    &BlocksListParams {
                        plc,
                        group,
                        cursor,
                        limit,
                    },
                )
                .await?;
                Ok(with_more_hint(
                    ToolOutput::new(to_value(&r)),
                    r.next_cursor.is_some(),
                ))
            }
            BlocksArgs::GetInterface { path } => Ok(ToolOutput::new(to_value(
                rpc_call::<rpc::BlocksGetInterface>(w, &PathParams { path }).await?,
            ))),
            BlocksArgs::ExportXml { path } => export(path, ExportFormat::Xml).await,
            BlocksArgs::ExportSource { path } => export(path, ExportFormat::SclSource).await,
            BlocksArgs::ExportSimaticSd { path } => self.export_simatic_sd(w, path).await,
            BlocksArgs::Compile {
                path,
                dry_run,
                severity,
                max_messages,
            } => {
                let p = CompileParams {
                    path,
                    dry_run,
                    max_messages,
                    severity,
                };
                let r = rpc_call::<rpc::PlcCompile>(w, &p).await?;
                let r = crate::compile_report::filtered(r, severity);
                let mut out = compile_output(&r);
                if !dry_run {
                    self.note_compile_modified(w, &mut out).await;
                }
                Ok(out)
            }
            BlocksArgs::ImportSd {
                plc,
                group,
                name,
                document,
                resources,
                block_title,
                block_comment,
                network_texts,
                culture,
                overwrite,
                dry_run,
                ..
            } => {
                let texts = crate::sd_write::InlineTexts {
                    block_title,
                    block_comment,
                    networks: network_texts,
                    culture,
                };
                self.import_sd(
                    w, plc, group, name, document, resources, texts, overwrite, dry_run,
                )
                .await
            }
            BlocksArgs::LadCheck { .. } | BlocksArgs::SdReference { .. } => Err(ToolError::internal(
                "dispatch",
                &"tia_blocks.lad_check / sd_reference are local",
            )),
            BlocksArgs::LadCheckTia { .. } | BlocksArgs::PatchNetwork { .. } => Err(ToolError::internal(
                "dispatch",
                &"tia_blocks.lad_check_tia / patch_network are composite",
            )),
            a @ (BlocksArgs::ImportXml { .. }
            | BlocksArgs::CreateFromSource { .. }
            | BlocksArgs::Delete { .. }) => self.blocks_m6(w, a).await,
        }
    }
}

async fn tags(w: &dyn WorkerConnection, a: TagsArgs) -> ToolResult {
    match a {
        TagsArgs::ListTables { plc, cursor, limit } => {
            let r = rpc_call::<rpc::TagsListTables>(w, &PlcParams { plc }).await?;
            local_page("tables", &r.tables, cursor, limit)
        }
        TagsArgs::ListTags { table, cursor, limit } => {
            let limit = Some(page(cursor.clone(), limit).effective_limit());
            let r = rpc_call::<rpc::TagsListTags>(w, &ListTagsParams { table, cursor, limit }).await?;
            Ok(with_more_hint(
                ToolOutput::new(to_value(&r)),
                r.next_cursor.is_some(),
            ))
        }
        TagsArgs::FindUsages { table, name, .. } => {
            // Without `table` the policy flow found it from `plc` (resolve.rs).
            let table = table.ok_or_else(|| ToolError::validation("find_usages needs `table` or `plc`"))?;
            let p = TagUsagesParams {
                table: table.clone(),
                name: name.clone(),
            };
            let r = rpc_call::<rpc::XrefTagUsages>(w, &p)
                .await
                .map_err(|e| crate::code_members::with_usages_hint(e, &name))?;
            let unavailable = r.source == XrefSource::Unavailable;
            let mut v = to_value(&r);
            if let Value::Object(m) = &mut v {
                m.insert("table".into(), json!(table));
                m.insert("name".into(), json!(name));
            }
            let mut out = ToolOutput::new(v);
            if let Some(h) = crate::code_members::usages_hint(&name) {
                out = out.hint(h);
            }
            Ok(if unavailable {
                out.hint("TIA offered no cross-references for this tag: the empty usage list says nothing")
            } else {
                out
            })
        }
        TagsArgs::CreateTag {
            table,
            name,
            datatype,
            address,
            comment,
            dry_run,
        } => {
            let p = CreateTagParams {
                table,
                name,
                datatype,
                address,
                comment,
                dry_run,
            };
            Ok(ToolOutput::new(to_value(
                rpc_call::<rpc::TagsCreateTag>(w, &p).await?,
            )))
        }
        TagsArgs::DeleteTag {
            table,
            name,
            confirm: _,
            force: _,
            dry_run,
        } => {
            let p = DeleteTagParams { table, name, dry_run };
            Ok(ToolOutput::new(to_value(
                rpc_call::<rpc::TagsDeleteTag>(w, &p).await?,
            )))
        }
        TagsArgs::DeleteTagsBulk {
            table,
            names,
            confirm: _,
            force: _,
            dry_run,
        } => {
            let p = DeleteTagsBulkParams {
                table,
                names,
                dry_run,
            };
            Ok(ToolOutput::new(to_value(
                rpc_call::<rpc::TagsDeleteTagsBulk>(w, &p).await?,
            )))
        }
        _ => Err(ToolError::internal(
            "dispatch",
            &"M6 tia_tags action routed to tags()",
        )),
    }
}

/// `(table, names, force, confirm)` of a tag delete (AC-030 usage check).
fn tag_delete_of(call: &ToolCall) -> Option<(ObjectPath, Vec<String>, bool, bool)> {
    match call {
        ToolCall::Tags(TagsArgs::DeleteTag {
            table,
            name,
            force,
            confirm,
            ..
        }) => Some((table.clone(), vec![name.clone()], *force, *confirm)),
        ToolCall::Tags(TagsArgs::DeleteTagsBulk {
            table,
            names,
            force,
            confirm,
            ..
        }) => Some((table.clone(), names.clone(), *force, *confirm)),
        _ => None,
    }
}

async fn object(w: &dyn WorkerConnection, a: ObjectArgs) -> ToolResult {
    match a {
        ObjectArgs::Describe { path, service } => Ok(ToolOutput::new(to_value(
            rpc_call::<rpc::ObjectDescribe>(w, &tia_protocol::ObjectDescribeParams { path, service }).await?,
        ))),
        ObjectArgs::GetAttributes { path, names, service } => Ok(ToolOutput::new(to_value(
            rpc_call::<rpc::ObjectGetAttributes>(w, &GetAttributesParams { path, names, service }).await?,
        ))),
        ObjectArgs::ListChildren {
            path,
            composition,
            cursor,
            limit,
        } => {
            let r = rpc_call::<rpc::ObjectListChildren>(w, &ListChildrenParams { path, composition }).await?;
            local_page("children", &r.children, cursor, limit)
        }
        ObjectArgs::SetAttributes { .. } | ObjectArgs::Invoke { .. } => Err(ToolError::internal(
            "dispatch",
            &"object write routed to object()",
        )),
    }
}

/// ADR-0020 (edit strategy direct): a successful write left the open project modified and unsaved.
/// A `tia_object.invoke` that resolved to a read (class R) changed nothing.
pub(crate) fn mark_unsaved(out: &mut ToolOutput) {
    if out.data.get("class").and_then(Value::as_str) == Some("R") {
        return;
    }
    if let Value::Object(m) = &mut out.data {
        m.insert("unsaved_changes".into(), json!(true));
    }
    let hint = crate::direct::UNSAVED_HINT.to_owned();
    if !out.next_hints.contains(&hint) {
        out.next_hints.push(hint);
    }
}

/// ADR-0020: how large a dispatched write is, for the temporary backup (None = never one).
fn dispatch_size(call: &ToolCall) -> Option<crate::direct::OpSize> {
    use crate::direct::OpSize;
    match call {
        ToolCall::Tags(TagsArgs::DeleteTagsBulk { names, .. }) => Some(OpSize::Deletes(names.len())),
        ToolCall::Hw(HwArgs::ImportAml { .. } | HwArgs::ImportHwdYaml { .. }) => Some(OpSize::Bulk),
        _ => None,
    }
}

/// Compile result with its messages as envelope diagnostics and a warning on errors.
pub(crate) fn compile_output(r: &tia_protocol::CompileResult) -> ToolOutput {
    let mut out = ToolOutput::new(to_value(r));
    out.diagnostics = r
        .messages
        .iter()
        .map(|m| Diagnostic {
            severity: m.severity,
            path: Some(m.path.clone()),
            line: m.line,
            code: None,
            message: m.description.clone(),
        })
        .collect();
    if r.errors > 0 {
        out = out.warn(
            "COMPILE_FAILED",
            format!("compile reported {} error(s)", r.errors),
        );
    }
    crate::compile_report::annotate_listing(r, &mut out);
    if let Some(m) = r
        .messages
        .iter()
        .find(|m| is_config_password_missing(&m.description))
    {
        out = out.hint(format!(
            "`{}`: a new CPU needs a password for its confidential PLC configuration data. \
             tia_hw(action=protect_plc_configuration, path=\"Devices/<device>/<CPU>\", interactive_password=true, \
             token=...) sets it: the person at the PC types it in the tia-mcp dialog (never the agent; class D, \
             tia_server(action=issue_token) first); dry_run:true reads the current protection",
            m.path
        ));
    }
    out
}

/// TIA's compile message for a CPU without a password for its confidential configuration data
/// (field report: "Password for confidential PLC configuration data is not configured in the PLC").
fn is_config_password_missing(text: &str) -> bool {
    let t = text.to_ascii_lowercase();
    t.contains("password") && t.contains("confidential") && t.contains("not configured")
}

/// Step 3: the action's capability must not be `unsupported` on the connected worker.
pub(crate) fn check_capability(
    w: &dyn WorkerConnection,
    row: &ActionSpec,
    warnings: &mut Vec<tia_protocol::Warning>,
) -> Result<(), ToolError> {
    let Some(hello) = w.hello() else { return Ok(()) };
    match hello.capabilities.get(row.capability) {
        Some(c) if c.status == CapabilityStatus::Unsupported => {
            let mut msg = format!(
                "{}.{} needs capability `{}`, which is not supported on TIA {}",
                row.tool, row.action, row.capability, hello.tia_version
            );
            if let Some(r) = &c.reason {
                msg.push_str(&format!(" ({r})"));
            }
            let hint = match &c.min_version {
                Some(v) => format!("requires TIA Portal {v} or later"),
                None => "not available on this TIA version / worker; see tia_server(action=get_capabilities)"
                    .into(),
            };
            Err(ToolError::new(ErrorCode::UnsupportedOnVersion, msg).with_hint(hint))
        }
        Some(c) if c.status == CapabilityStatus::Supported => Ok(()),
        _ => {
            warnings.push(tia_protocol::Warning {
                code: "CAPABILITY_UNKNOWN".into(),
                message: format!("support for `{}` on this worker is unknown", row.capability),
            });
            Ok(())
        }
    }
}

pub(crate) async fn rpc_call<M: RpcMethod>(
    w: &dyn WorkerConnection,
    p: &M::Params,
) -> Result<M::Result, ToolError> {
    w.call_typed::<M>(p).await.map_err(ToolError::from)
}

pub(crate) fn to_value<T: Serialize>(v: T) -> Value {
    serde_json::to_value(v).unwrap_or(Value::Null)
}

/// `tia_session(action=status)` data, with a hint when the TIA Portal of the session is gone or the project was
/// closed in TIA Portal (ADR-0019 amendment 2026-12-14).
pub(crate) fn session_status_output(st: tia_protocol::SessionStatus) -> ToolOutput {
    let exited = st.tia_exited;
    let lost_pid = st.tia_pid;
    let closed = st.project_closed_in_tia.clone();
    let mut out = ToolOutput::new(to_value(st));
    match exited {
        Some(true) => {
            out = out.hint(format!(
                "TIA Portal pid {} has exited (closed or crashed): {}",
                lost_pid.map_or_else(|| "?".to_owned(), |p| p.to_string()),
                crate::attach_hint::TIA_EXITED_HINT
            ));
        }
        Some(false) => {
            out = out.hint(crate::attach_hint::connection_lost_hint(lost_pid));
        }
        None => {}
    }
    if let Some(p) = closed {
        out = out.hint(format!(
            "the project `{p}` was closed in TIA Portal (not through tia-mcp): \
             tia_session(action=open_project, path={p}) opens it again"
        ));
    }
    out
}
fn page(cursor: Option<String>, limit: Option<u32>) -> Page {
    Page { cursor, limit }
}

fn with_more_hint(out: ToolOutput, more: bool) -> ToolOutput {
    if more {
        out.hint("more results: repeat the call with cursor=<next_cursor>")
    } else {
        out
    }
}

/// Paginate a full list locally: `{<key>: [...], next_cursor?, total}`.
pub(crate) fn local_page<T: Serialize>(
    key: &str,
    items: &[T],
    cursor: Option<String>,
    limit: Option<u32>,
) -> ToolResult {
    let p = page(cursor, limit);
    let (slice, next) = p.slice(items).map_err(|e| {
        ToolError::validation(e.to_string()).with_hint("pass the next_cursor of the previous page unchanged")
    })?;
    let mut m = serde_json::Map::new();
    m.insert(key.to_owned(), to_value(slice));
    if let Some(n) = &next {
        m.insert("next_cursor".into(), json!(n));
    }
    m.insert("total".into(), json!(items.len()));
    Ok(with_more_hint(ToolOutput::new(Value::Object(m)), next.is_some()))
}

/// The object an action targets, for audit and tokens.
pub(crate) fn target_of(args: &Value) -> Option<String> {
    [
        "path",
        "parent",
        "table",
        "dir",
        "target_dir",
        "plc",
        "root",
        "export_id",
        "pid",
    ]
    .iter()
    .find_map(|k| match args.get(*k)? {
        Value::String(s) => Some(truncate(s, 256)),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    })
}

pub(crate) fn truncate(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

/// Like [`truncate`], with a `…` marker when something was cut.
fn truncate_marked(s: &str, max: usize) -> String {
    let mut it = s.chars();
    let mut out: String = it.by_ref().take(max).collect();
    if it.next().is_some() {
        out.push('…');
    }
    out
}

/// Serialized size of a JSON value, without building the text.
pub(crate) fn json_size(v: &Value) -> usize {
    struct Count(usize);
    impl std::io::Write for Count {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0 = self.0.saturating_add(buf.len());
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut c = Count(0);
    match serde_json::to_writer(&mut c, v) {
        Ok(()) => c.0,
        Err(_) => usize::MAX,
    }
}

/// A call slower than this is logged at `warn` (the log file keeps `info` and above).
const SLOW_CALL_MS: u64 = 30_000;

/// One log line per tool call (tool, action, outcome, duration; never the arguments), so failures
/// and slow calls of a session can be read from the log file afterwards.
fn log_call(tool: &str, action: &str, env: &Envelope, elapsed_ms: u64) {
    let code = env.error.as_ref().map(|e| e.code.to_string());
    let code = code.as_deref().unwrap_or("-");
    if !env.ok {
        tracing::warn!(target: "tia_mcp::call", tool, action, code, elapsed_ms, "call failed");
    } else if elapsed_ms >= SLOW_CALL_MS {
        tracing::warn!(target: "tia_mcp::call", tool, action, elapsed_ms, "slow call");
    } else {
        tracing::info!(target: "tia_mcp::call", tool, action, elapsed_ms, "call ok");
    }
}
