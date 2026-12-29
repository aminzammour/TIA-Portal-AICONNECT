//! Executing a plan: the [`HwExecutor`] abstraction, [`apply`], and two executors for tests and fakes
//! ([`RecordingExecutor`], [`StateExecutor`]). The real executor (worker calls) lives on the MCP side.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::model::{
    Attributes, Device, DeviceItem, HwState, Interface, InterfaceRef, IoSystem, Subnet, SubnetKind, attr,
};
use crate::plan::{AttrTarget, HwOp, HwPlan, PlanStale, check_fresh};

/// Failure of one operation. `code` is a stable error code (`NOT_FOUND`, `ALREADY_EXISTS`, `OPENNESS_EXCEPTION`, …).
#[derive(Debug, Clone, PartialEq, Eq, Error, Serialize, Deserialize, JsonSchema)]
#[error("{code}: {message}")]
pub struct ExecError {
    pub code: String,
    pub message: String,
}

impl ExecError {
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
}

/// One method per change kind. Implementations perform exactly one project change per call.
pub trait HwExecutor {
    fn create_device(&mut self, device: &str, type_identifier: &str) -> Result<(), ExecError>;
    fn delete_device(&mut self, device: &str) -> Result<(), ExecError>;
    fn plug_module(
        &mut self,
        device: &str,
        rack: u32,
        slot: u32,
        type_identifier: &str,
        name: Option<&str>,
    ) -> Result<(), ExecError>;
    fn unplug_module(&mut self, device: &str, rack: u32, slot: u32) -> Result<(), ExecError>;
    fn set_attributes(&mut self, target: &AttrTarget, attributes: &Attributes) -> Result<(), ExecError>;
    fn create_subnet(&mut self, subnet: &str, kind: SubnetKind) -> Result<(), ExecError>;
    fn delete_subnet(&mut self, subnet: &str) -> Result<(), ExecError>;
    fn connect_interface(&mut self, device: &str, interface: &str, subnet: &str) -> Result<(), ExecError>;
    fn disconnect_interface(&mut self, device: &str, interface: &str, subnet: &str) -> Result<(), ExecError>;
    fn create_io_system(
        &mut self,
        io_system: &str,
        controller: &InterfaceRef,
        subnet: &str,
    ) -> Result<(), ExecError>;
    fn delete_io_system(&mut self, io_system: &str) -> Result<(), ExecError>;
    fn assign_to_io_system(
        &mut self,
        device: &str,
        interface: &str,
        io_system: &str,
    ) -> Result<(), ExecError>;
    fn unassign_from_io_system(
        &mut self,
        device: &str,
        interface: &str,
        io_system: &str,
    ) -> Result<(), ExecError>;
}

/// Dispatch one op to the matching executor method.
pub fn execute_op<E: HwExecutor + ?Sized>(exec: &mut E, op: &HwOp) -> Result<(), ExecError> {
    match op {
        HwOp::CreateDevice {
            device,
            type_identifier,
        } => exec.create_device(device, type_identifier),
        HwOp::DeleteDevice { device } => exec.delete_device(device),
        HwOp::PlugModule {
            device,
            rack,
            slot,
            type_identifier,
            name,
        } => exec.plug_module(device, *rack, *slot, type_identifier, name.as_deref()),
        HwOp::UnplugModule { device, rack, slot } => exec.unplug_module(device, *rack, *slot),
        HwOp::SetAttributes { target, attributes } => exec.set_attributes(target, attributes),
        HwOp::CreateSubnet { subnet, kind } => exec.create_subnet(subnet, *kind),
        HwOp::DeleteSubnet { subnet } => exec.delete_subnet(subnet),
        HwOp::ConnectInterface {
            device,
            interface,
            subnet,
        } => exec.connect_interface(device, interface, subnet),
        HwOp::DisconnectInterface {
            device,
            interface,
            subnet,
        } => exec.disconnect_interface(device, interface, subnet),
        HwOp::CreateIoSystem {
            io_system,
            controller,
            subnet,
        } => exec.create_io_system(io_system, controller, subnet),
        HwOp::DeleteIoSystem { io_system } => exec.delete_io_system(io_system),
        HwOp::AssignToIoSystem {
            device,
            interface,
            io_system,
        } => exec.assign_to_io_system(device, interface, io_system),
        HwOp::UnassignFromIoSystem {
            device,
            interface,
            io_system,
        } => exec.unassign_from_io_system(device, interface, io_system),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FailedChange {
    pub id: String,
    pub error: ExecError,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum RollbackOutcome {
    /// Every change succeeded.
    NotNeeded,
    Done,
    Failed {
        error: ExecError,
    },
}

/// Outcome of [`apply`]: which changes ran, which one failed, which never ran.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ApplyReport {
    pub plan_id: String,
    pub ok: bool,
    pub done: Vec<String>,
    pub failed: Option<FailedChange>,
    pub not_run: Vec<String>,
    pub rollback: RollbackOutcome,
}

/// Run the plan's changes in order, stop at the first failure and call `rollback` with the ids that were done
/// (the MCP side restores the pre-apply snapshot there). Does not check staleness: see [`apply_checked`].
pub fn apply<E: HwExecutor + ?Sized>(
    plan: &HwPlan,
    exec: &mut E,
    rollback: &mut dyn FnMut(&[String]) -> Result<(), ExecError>,
) -> ApplyReport {
    let mut done = Vec::new();
    for (i, c) in plan.changes.iter().enumerate() {
        if let Err(error) = execute_op(exec, &c.op) {
            let rb = match rollback(&done) {
                Ok(()) => RollbackOutcome::Done,
                Err(error) => RollbackOutcome::Failed { error },
            };
            return ApplyReport {
                plan_id: plan.plan_id.clone(),
                ok: false,
                done,
                failed: Some(FailedChange {
                    id: c.id.clone(),
                    error,
                }),
                not_run: plan.changes[i + 1..].iter().map(|c| c.id.clone()).collect(),
                rollback: rb,
            };
        }
        done.push(c.id.clone());
    }
    ApplyReport {
        plan_id: plan.plan_id.clone(),
        ok: true,
        done,
        failed: None,
        not_run: vec![],
        rollback: RollbackOutcome::NotNeeded,
    }
}

/// [`apply`] after the `PLAN_STALE` check against the current project hash.
pub fn apply_checked<E: HwExecutor + ?Sized>(
    plan: &HwPlan,
    current_project_hash: &str,
    exec: &mut E,
    rollback: &mut dyn FnMut(&[String]) -> Result<(), ExecError>,
) -> Result<ApplyReport, PlanStale> {
    check_fresh(plan, current_project_hash)?;
    Ok(apply(plan, exec, rollback))
}

// -------------------------------------------------------------------------------------------------------------
// In-memory semantics of each op (used by the planner's simulation and by StateExecutor).

fn not_found(what: impl Into<String>) -> ExecError {
    ExecError::new("NOT_FOUND", what)
}
fn dependent(what: impl Into<String>) -> ExecError {
    ExecError::new("VALIDATION_FAILED", what)
}
fn exists(what: impl Into<String>) -> ExecError {
    ExecError::new("ALREADY_EXISTS", what)
}

impl HwState {
    /// Apply one op to the in-memory model. The model is strict where TIA's behaviour is not verified: deleting a
    /// device that controls an IO system, deleting a subnet that carries an IO system, or disconnecting an
    /// interface that is controller or member of an IO system on that subnet fails (the planner emits explicit
    /// ops first). Cascades kept: deleting a device removes its connections and memberships; deleting a subnet
    /// disconnects its interfaces; deleting an IO system releases its members. Interfaces exist implicitly: the
    /// first use of a label on a device creates the entry.
    pub fn apply_op(&mut self, op: &HwOp) -> Result<(), ExecError> {
        match op {
            HwOp::CreateDevice {
                device,
                type_identifier,
            } => {
                if self.device(device).is_some() {
                    return Err(exists(format!("device `{device}`")));
                }
                self.devices.push(Device {
                    name: device.clone(),
                    type_identifier: type_identifier.clone(),
                    items: vec![],
                    interfaces: vec![],
                    attributes: Attributes::new(),
                });
            }
            HwOp::DeleteDevice { device } => {
                if self.device(device).is_none() {
                    return Err(not_found(format!("device `{device}`")));
                }
                if let Some(io) = self.io_systems.iter().find(|io| &io.controller.device == device) {
                    return Err(dependent(format!(
                        "device `{device}` controls IO system `{}`",
                        io.name
                    )));
                }
                self.devices.retain(|d| &d.name != device);
                for io in &mut self.io_systems {
                    io.members.retain(|m| &m.device != device);
                }
                for s in &mut self.subnets {
                    s.interfaces.retain(|m| &m.device != device);
                }
            }
            HwOp::PlugModule {
                device,
                rack,
                slot,
                type_identifier,
                name,
            } => {
                let d = self
                    .device_mut(device)
                    .ok_or_else(|| not_found(format!("device `{device}`")))?;
                if d.items.iter().any(|i| i.rack == *rack && i.slot == *slot) {
                    return Err(exists(format!("`{device}` rack {rack} slot {slot} is occupied")));
                }
                d.items.push(DeviceItem {
                    name: name.clone().unwrap_or_else(|| format!("Module_{rack}_{slot}")),
                    rack: *rack,
                    slot: *slot,
                    type_identifier: Some(type_identifier.clone()),
                    built_in: false,
                    attributes: Attributes::new(),
                    children: vec![],
                });
            }
            HwOp::UnplugModule { device, rack, slot } => {
                let d = self
                    .device_mut(device)
                    .ok_or_else(|| not_found(format!("device `{device}`")))?;
                let pos = d
                    .items
                    .iter()
                    .position(|i| i.rack == *rack && i.slot == *slot)
                    .ok_or_else(|| not_found(format!("`{device}` rack {rack} slot {slot}")))?;
                if d.items[pos].built_in {
                    return Err(ExecError::new(
                        "UNSUPPORTED_BY_API",
                        "built-in items cannot be unplugged",
                    ));
                }
                d.items.remove(pos);
            }
            HwOp::SetAttributes { target, attributes } => match target {
                AttrTarget::Device { device } => {
                    let d = self
                        .device_mut(device)
                        .ok_or_else(|| not_found(format!("device `{device}`")))?;
                    d.attributes.extend(attributes.clone());
                }
                AttrTarget::Module { device, rack, slot } => {
                    let d = self
                        .device_mut(device)
                        .ok_or_else(|| not_found(format!("device `{device}`")))?;
                    let it = d
                        .items
                        .iter_mut()
                        .find(|i| i.rack == *rack && i.slot == *slot)
                        .ok_or_else(|| not_found(format!("`{device}` rack {rack} slot {slot}")))?;
                    for (k, v) in attributes {
                        if k == attr::NAME {
                            it.name = v
                                .as_str()
                                .ok_or_else(|| {
                                    ExecError::new("VALIDATION_FAILED", "module name must be a string")
                                })?
                                .to_string();
                        } else {
                            it.attributes.insert(k.clone(), v.clone());
                        }
                    }
                }
                AttrTarget::Interface { device, interface } => {
                    let itf = self.interface_mut(device, interface)?;
                    itf.attributes.extend(attributes.clone());
                }
            },
            HwOp::CreateSubnet { subnet, kind } => {
                if self.subnet(subnet).is_some() {
                    return Err(exists(format!("subnet `{subnet}`")));
                }
                self.subnets.push(Subnet {
                    name: subnet.clone(),
                    kind: *kind,
                    interfaces: vec![],
                });
            }
            HwOp::DeleteSubnet { subnet } => {
                if self.subnet(subnet).is_none() {
                    return Err(not_found(format!("subnet `{subnet}`")));
                }
                if let Some(io) = self.io_systems.iter().find(|io| &io.subnet == subnet) {
                    return Err(dependent(format!(
                        "subnet `{subnet}` carries IO system `{}`",
                        io.name
                    )));
                }
                self.subnets.retain(|s| &s.name != subnet);
            }
            HwOp::ConnectInterface {
                device,
                interface,
                subnet,
            } => {
                self.interface_mut(device, interface)?;
                let r = InterfaceRef::new(device, interface);
                if let Some(s) = self.subnet_of(&r) {
                    return Err(exists(format!("`{r}` is already connected to `{s}`")));
                }
                let s = self.subnets.iter_mut().find(|s| &s.name == subnet);
                s.ok_or_else(|| not_found(format!("subnet `{subnet}`")))?
                    .interfaces
                    .push(r);
            }
            HwOp::DisconnectInterface {
                device,
                interface,
                subnet,
            } => {
                let r = InterfaceRef::new(device, interface);
                if let Some(io) = self
                    .io_systems
                    .iter()
                    .find(|io| &io.subnet == subnet && (io.controller == r || io.members.contains(&r)))
                {
                    return Err(dependent(format!("`{r}` takes part in IO system `{}`", io.name)));
                }
                let s = self.subnets.iter_mut().find(|s| &s.name == subnet);
                let s = s.ok_or_else(|| not_found(format!("subnet `{subnet}`")))?;
                let before = s.interfaces.len();
                s.interfaces.retain(|m| m != &r);
                if s.interfaces.len() == before {
                    return Err(not_found(format!("`{r}` is not connected to `{subnet}`")));
                }
            }
            HwOp::CreateIoSystem {
                io_system,
                controller,
                subnet,
            } => {
                if self.io_system(io_system).is_some() {
                    return Err(exists(format!("IO system `{io_system}`")));
                }
                if self.subnet_of(controller) != Some(subnet.as_str()) {
                    return Err(ExecError::new(
                        "VALIDATION_FAILED",
                        format!("controller `{controller}` is not connected to `{subnet}`"),
                    ));
                }
                if self.io_systems.iter().any(|io| &io.controller == controller) {
                    return Err(exists(format!("`{controller}` already controls an IO system")));
                }
                self.io_systems.push(IoSystem {
                    name: io_system.clone(),
                    controller: controller.clone(),
                    subnet: subnet.clone(),
                    members: vec![],
                });
            }
            HwOp::DeleteIoSystem { io_system } => {
                if self.io_system(io_system).is_none() {
                    return Err(not_found(format!("IO system `{io_system}`")));
                }
                self.io_systems.retain(|io| &io.name != io_system);
            }
            HwOp::AssignToIoSystem {
                device,
                interface,
                io_system,
            } => {
                let r = InterfaceRef::new(device, interface);
                if let Some(x) = self.io_system_of_member(&r) {
                    return Err(exists(format!("`{r}` is already in IO system `{x}`")));
                }
                let sub = self.subnet_of(&r).map(str::to_string);
                let io = self.io_systems.iter_mut().find(|io| &io.name == io_system);
                let io = io.ok_or_else(|| not_found(format!("IO system `{io_system}`")))?;
                if sub.as_deref() != Some(io.subnet.as_str()) || io.controller == r {
                    return Err(ExecError::new(
                        "VALIDATION_FAILED",
                        format!("`{r}` is not on subnet `{}` or is the controller", io.subnet),
                    ));
                }
                io.members.push(r);
            }
            HwOp::UnassignFromIoSystem {
                device,
                interface,
                io_system,
            } => {
                let r = InterfaceRef::new(device, interface);
                let io = self.io_systems.iter_mut().find(|io| &io.name == io_system);
                let io = io.ok_or_else(|| not_found(format!("IO system `{io_system}`")))?;
                let before = io.members.len();
                io.members.retain(|m| m != &r);
                if io.members.len() == before {
                    return Err(not_found(format!("`{r}` is not in IO system `{io_system}`")));
                }
            }
        }
        Ok(())
    }

    fn interface_mut(&mut self, device: &str, interface: &str) -> Result<&mut Interface, ExecError> {
        let d = self
            .device_mut(device)
            .ok_or_else(|| not_found(format!("device `{device}`")))?;
        if let Some(pos) = d.interfaces.iter().position(|i| i.name == interface) {
            return Ok(&mut d.interfaces[pos]);
        }
        d.interfaces.push(Interface {
            name: interface.to_string(),
            attributes: Attributes::new(),
        });
        Ok(d.interfaces.last_mut().expect("just pushed"))
    }
}

/// Executes ops against an in-memory [`HwState`] (tests, fake worker).
#[derive(Debug, Clone, Default)]
pub struct StateExecutor {
    pub state: HwState,
}

impl StateExecutor {
    pub fn new(state: HwState) -> Self {
        Self { state }
    }
}

/// Records every call; optionally fails the call with the given 0-based index (that call is recorded too).
#[derive(Debug, Clone, Default)]
pub struct RecordingExecutor {
    pub calls: Vec<HwOp>,
    pub fail_at: Option<usize>,
}

impl RecordingExecutor {
    pub fn failing_at(index: usize) -> Self {
        Self {
            calls: vec![],
            fail_at: Some(index),
        }
    }
}

/// Single-op entry point shared by the in-crate executors.
trait RunOp {
    fn run(&mut self, op: HwOp) -> Result<(), ExecError>;
}

impl RunOp for StateExecutor {
    fn run(&mut self, op: HwOp) -> Result<(), ExecError> {
        self.state.apply_op(&op)
    }
}

impl RunOp for RecordingExecutor {
    fn run(&mut self, op: HwOp) -> Result<(), ExecError> {
        let i = self.calls.len();
        let kind = op.kind();
        self.calls.push(op);
        if self.fail_at == Some(i) {
            return Err(ExecError::new(
                "OPENNESS_EXCEPTION",
                format!("injected failure at call {i} ({kind})"),
            ));
        }
        Ok(())
    }
}

macro_rules! impl_executor_via_run_op {
    ($t:ty) => {
        impl HwExecutor for $t {
            fn create_device(&mut self, device: &str, type_identifier: &str) -> Result<(), ExecError> {
                self.run(HwOp::CreateDevice {
                    device: device.into(),
                    type_identifier: type_identifier.into(),
                })
            }
            fn delete_device(&mut self, device: &str) -> Result<(), ExecError> {
                self.run(HwOp::DeleteDevice {
                    device: device.into(),
                })
            }
            fn plug_module(
                &mut self,
                device: &str,
                rack: u32,
                slot: u32,
                type_identifier: &str,
                name: Option<&str>,
            ) -> Result<(), ExecError> {
                self.run(HwOp::PlugModule {
                    device: device.into(),
                    rack,
                    slot,
                    type_identifier: type_identifier.into(),
                    name: name.map(Into::into),
                })
            }
            fn unplug_module(&mut self, device: &str, rack: u32, slot: u32) -> Result<(), ExecError> {
                self.run(HwOp::UnplugModule {
                    device: device.into(),
                    rack,
                    slot,
                })
            }
            fn set_attributes(
                &mut self,
                target: &AttrTarget,
                attributes: &Attributes,
            ) -> Result<(), ExecError> {
                self.run(HwOp::SetAttributes {
                    target: target.clone(),
                    attributes: attributes.clone(),
                })
            }
            fn create_subnet(&mut self, subnet: &str, kind: SubnetKind) -> Result<(), ExecError> {
                self.run(HwOp::CreateSubnet {
                    subnet: subnet.into(),
                    kind,
                })
            }
            fn delete_subnet(&mut self, subnet: &str) -> Result<(), ExecError> {
                self.run(HwOp::DeleteSubnet {
                    subnet: subnet.into(),
                })
            }
            fn connect_interface(
                &mut self,
                device: &str,
                interface: &str,
                subnet: &str,
            ) -> Result<(), ExecError> {
                self.run(HwOp::ConnectInterface {
                    device: device.into(),
                    interface: interface.into(),
                    subnet: subnet.into(),
                })
            }
            fn disconnect_interface(
                &mut self,
                device: &str,
                interface: &str,
                subnet: &str,
            ) -> Result<(), ExecError> {
                self.run(HwOp::DisconnectInterface {
                    device: device.into(),
                    interface: interface.into(),
                    subnet: subnet.into(),
                })
            }
            fn create_io_system(
                &mut self,
                io_system: &str,
                controller: &InterfaceRef,
                subnet: &str,
            ) -> Result<(), ExecError> {
                self.run(HwOp::CreateIoSystem {
                    io_system: io_system.into(),
                    controller: controller.clone(),
                    subnet: subnet.into(),
                })
            }
            fn delete_io_system(&mut self, io_system: &str) -> Result<(), ExecError> {
                self.run(HwOp::DeleteIoSystem {
                    io_system: io_system.into(),
                })
            }
            fn assign_to_io_system(
                &mut self,
                device: &str,
                interface: &str,
                io_system: &str,
            ) -> Result<(), ExecError> {
                self.run(HwOp::AssignToIoSystem {
                    device: device.into(),
                    interface: interface.into(),
                    io_system: io_system.into(),
                })
            }
            fn unassign_from_io_system(
                &mut self,
                device: &str,
                interface: &str,
                io_system: &str,
            ) -> Result<(), ExecError> {
                self.run(HwOp::UnassignFromIoSystem {
                    device: device.into(),
                    interface: interface.into(),
                    io_system: io_system.into(),
                })
            }
        }
    };
}

impl_executor_via_run_op!(StateExecutor);
impl_executor_via_run_op!(RecordingExecutor);

// -------------------------------------------------------------------------------------------------------------
// Asynchronous execution (the MCP side: every op is a worker call).

/// Boxed `Send` future of an [`AsyncHwExecutor`] (no runtime dependency in this crate).
pub type ExecFuture<'a, T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;

/// Executor whose operations are asynchronous (one worker call or a few per op). `rollback` undoes everything
/// done so far; the MCP side restores the snapshot it took before the first op.
pub trait AsyncHwExecutor: Send {
    fn execute<'a>(&'a mut self, op: &'a HwOp) -> ExecFuture<'a, Result<(), ExecError>>;
    fn rollback<'a>(&'a mut self, done: &'a [String]) -> ExecFuture<'a, Result<(), ExecError>>;
}

/// [`apply`] for an [`AsyncHwExecutor`]: same order, same stop-at-first-failure and report; the rollback is the
/// executor's own.
pub async fn apply_async<E: AsyncHwExecutor + ?Sized>(plan: &HwPlan, exec: &mut E) -> ApplyReport {
    let mut done = Vec::new();
    for (i, c) in plan.changes.iter().enumerate() {
        if let Err(error) = exec.execute(&c.op).await {
            let rollback = match exec.rollback(&done).await {
                Ok(()) => RollbackOutcome::Done,
                Err(error) => RollbackOutcome::Failed { error },
            };
            return ApplyReport {
                plan_id: plan.plan_id.clone(),
                ok: false,
                done,
                failed: Some(FailedChange {
                    id: c.id.clone(),
                    error,
                }),
                not_run: plan.changes[i + 1..].iter().map(|c| c.id.clone()).collect(),
                rollback,
            };
        }
        done.push(c.id.clone());
    }
    ApplyReport {
        plan_id: plan.plan_id.clone(),
        ok: true,
        done,
        failed: None,
        not_run: vec![],
        rollback: RollbackOutcome::NotNeeded,
    }
}

/// Runs a synchronous [`HwExecutor`] as an [`AsyncHwExecutor`]; the rollback restores a clone of the executor
/// taken before the first op (what a snapshot restore does on the MCP side).
#[derive(Debug, Clone)]
pub struct SyncAsAsync<E> {
    pub inner: E,
    before: Option<E>,
}

impl<E: Clone> SyncAsAsync<E> {
    pub fn new(inner: E) -> Self {
        Self { inner, before: None }
    }
}

impl<E: HwExecutor + Clone + Send> AsyncHwExecutor for SyncAsAsync<E> {
    fn execute<'a>(&'a mut self, op: &'a HwOp) -> ExecFuture<'a, Result<(), ExecError>> {
        if self.before.is_none() {
            self.before = Some(self.inner.clone());
        }
        let r = execute_op(&mut self.inner, op);
        Box::pin(std::future::ready(r))
    }
    fn rollback<'a>(&'a mut self, _done: &'a [String]) -> ExecFuture<'a, Result<(), ExecError>> {
        if let Some(b) = self.before.take() {
            self.inner = b;
        }
        Box::pin(std::future::ready(Ok(())))
    }
}
