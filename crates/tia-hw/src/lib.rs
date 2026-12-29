//! tia-hw — pure-Rust hardware planning core (SPEC §5.5, §7.3; ADR-0011). No Siemens types; builds on Linux.
//!
//! - [`model`]: [`HwState`], the hardware configuration as re-read from a project.
//! - [`spec`]: [`HwPlanSpec`], the declarative desired state.
//! - [`validate`](mod@validate): offline checks with stable codes and JSON paths.
//! - [`plan`](mod@plan): ordered, deterministic change set with risks and a `plan_id`; `PLAN_STALE` check.
//! - [`exec`]: [`HwExecutor`] trait, [`apply`], [`RecordingExecutor`], [`StateExecutor`].
//! - [`oracle`](mod@oracle): spec vs re-read state.

pub mod exec;
pub mod model;
pub mod oracle;
pub mod plan;
pub mod spec;
pub mod validate;

pub use exec::{
    ApplyReport, AsyncHwExecutor, ExecError, ExecFuture, FailedChange, HwExecutor, RecordingExecutor,
    RollbackOutcome, StateExecutor, SyncAsAsync, apply, apply_async, apply_checked, execute_op,
};
pub use model::{
    Attributes, Device, DeviceItem, HwState, Interface, InterfaceRef, IoSystem, Subnet, SubnetKind, attr,
};
pub use oracle::{Mismatch, oracle};
pub use plan::{AttrTarget, HwChange, HwOp, HwPlan, HwRisk, PlanStale, check_fresh, compute_plan_id, plan};
pub use spec::{DeviceSpec, HwPlanSpec, InterfaceSpec, IoSystemSpec, ModuleSpec, SubnetSpec};
pub use validate::{
    HwIssue, ParsedIp, TypeIdKind, parse_ip, validate, validate_pn_name, validate_type_identifier,
};
