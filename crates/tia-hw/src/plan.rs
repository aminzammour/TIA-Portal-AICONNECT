//! Diff of current state vs desired spec into an ordered, deterministic change set.

use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use thiserror::Error;

use crate::model::{Attributes, HwState, InterfaceRef, SubnetKind, attr, sha256_hex};
use crate::spec::{HwPlanSpec, NormSpec};
use crate::validate::{HwIssue, codes, validate};

/// Object an attribute change applies to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AttrTarget {
    Device { device: String },
    Module { device: String, rack: u32, slot: u32 },
    Interface { device: String, interface: String },
}

impl std::fmt::Display for AttrTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AttrTarget::Device { device } => write!(f, "device `{device}`"),
            AttrTarget::Module { device, rack, slot } => {
                write!(f, "module `{device}` rack {rack} slot {slot}")
            }
            AttrTarget::Interface { device, interface } => write!(f, "interface `{device}/{interface}`"),
        }
    }
}

/// One executable operation. Serialized with `op` = stable snake_case kind.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum HwOp {
    CreateDevice {
        device: String,
        type_identifier: String,
    },
    DeleteDevice {
        device: String,
    },
    PlugModule {
        device: String,
        rack: u32,
        slot: u32,
        type_identifier: String,
        name: Option<String>,
    },
    UnplugModule {
        device: String,
        rack: u32,
        slot: u32,
    },
    SetAttributes {
        target: AttrTarget,
        attributes: Attributes,
    },
    CreateSubnet {
        subnet: String,
        kind: SubnetKind,
    },
    DeleteSubnet {
        subnet: String,
    },
    ConnectInterface {
        device: String,
        interface: String,
        subnet: String,
    },
    DisconnectInterface {
        device: String,
        interface: String,
        subnet: String,
    },
    CreateIoSystem {
        io_system: String,
        controller: InterfaceRef,
        subnet: String,
    },
    DeleteIoSystem {
        io_system: String,
    },
    AssignToIoSystem {
        device: String,
        interface: String,
        io_system: String,
    },
    UnassignFromIoSystem {
        device: String,
        interface: String,
        io_system: String,
    },
}

impl HwOp {
    /// Stable kind string (same as the serialized `op` tag).
    pub fn kind(&self) -> &'static str {
        match self {
            HwOp::CreateDevice { .. } => "create_device",
            HwOp::DeleteDevice { .. } => "delete_device",
            HwOp::PlugModule { .. } => "plug_module",
            HwOp::UnplugModule { .. } => "unplug_module",
            HwOp::SetAttributes { .. } => "set_attributes",
            HwOp::CreateSubnet { .. } => "create_subnet",
            HwOp::DeleteSubnet { .. } => "delete_subnet",
            HwOp::ConnectInterface { .. } => "connect_interface",
            HwOp::DisconnectInterface { .. } => "disconnect_interface",
            HwOp::CreateIoSystem { .. } => "create_io_system",
            HwOp::DeleteIoSystem { .. } => "delete_io_system",
            HwOp::AssignToIoSystem { .. } => "assign_to_io_system",
            HwOp::UnassignFromIoSystem { .. } => "unassign_from_io_system",
        }
    }
}

/// A planned change with a stable id and before/after views.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HwChange {
    /// `c<nnn>-<kind>`, stable for a given (state, spec).
    pub id: String,
    #[serde(flatten)]
    pub op: HwOp,
    pub before: Value,
    pub after: Value,
}

/// Stable risk codes.
pub mod risks {
    pub const DELETE_DEVICE: &str = "RISK_DELETE_DEVICE";
    pub const RECREATE_DEVICE: &str = "RISK_RECREATE_DEVICE";
    pub const REPLACE_MODULE: &str = "RISK_REPLACE_MODULE";
    pub const UNPLUG_MODULE: &str = "RISK_UNPLUG_MODULE";
    pub const DELETE_SUBNET: &str = "RISK_DELETE_SUBNET";
    pub const DELETE_IO_SYSTEM: &str = "RISK_DELETE_IO_SYSTEM";
    pub const IP_CHANGE_IN_IO_SYSTEM: &str = "RISK_IP_CHANGE_IN_IO_SYSTEM";
    pub const PN_NAME_CHANGE_IN_IO_SYSTEM: &str = "RISK_PN_NAME_CHANGE_IN_IO_SYSTEM";
    pub const LEAVE_IO_SYSTEM: &str = "RISK_LEAVE_IO_SYSTEM";
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HwRisk {
    pub code: String,
    pub change_id: String,
    pub message: String,
}

/// Result of [`plan`]: execute exactly these changes, in this order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HwPlan {
    /// sha256 over (project_hash, changes).
    pub plan_id: String,
    pub project_hash: String,
    pub changes: Vec<HwChange>,
    pub risks: Vec<HwRisk>,
}

impl HwPlan {
    pub fn is_empty(&self) -> bool {
        self.changes.is_empty()
    }
}

/// `apply` was asked to run a plan computed on another project state.
#[derive(Debug, Clone, PartialEq, Eq, Error, Serialize)]
#[error("PLAN_STALE: plan {plan_id} was computed for project hash {expected}, the project is now {actual}")]
pub struct PlanStale {
    pub plan_id: String,
    pub expected: String,
    pub actual: String,
}

impl PlanStale {
    pub const CODE: &'static str = "PLAN_STALE";
}

/// Reject a plan whose project hash no longer matches the project.
pub fn check_fresh(plan: &HwPlan, current_project_hash: &str) -> Result<(), PlanStale> {
    if plan.project_hash == current_project_hash {
        Ok(())
    } else {
        Err(PlanStale {
            plan_id: plan.plan_id.clone(),
            expected: plan.project_hash.clone(),
            actual: current_project_hash.to_string(),
        })
    }
}

/// Deterministic plan id over the project hash and the ordered changes.
pub fn compute_plan_id(project_hash: &str, changes: &[HwChange]) -> String {
    let body = json!({ "project_hash": project_hash, "changes": changes });
    format!(
        "hwp-{}",
        sha256_hex(&serde_json::to_vec(&body).unwrap_or_default())
    )
}

struct Builder {
    w: HwState,
    changes: Vec<HwChange>,
    risks: Vec<(String, String)>, // (code, message) for the next pushed change
    risk_list: Vec<HwRisk>,
}

impl Builder {
    fn risk(&mut self, code: &str, message: String) {
        self.risks.push((code.to_string(), message));
    }

    fn push(&mut self, op: HwOp, before: Value, after: Value) -> Result<(), Vec<HwIssue>> {
        self.w.apply_op(&op).map_err(|e| {
            vec![HwIssue::new(
                codes::PLAN_INTERNAL,
                "$",
                format!("simulating `{}` failed: {} ({})", op.kind(), e.message, e.code),
            )]
        })?;
        let id = format!("c{:03}-{}", self.changes.len() + 1, op.kind());
        for (code, message) in self.risks.drain(..) {
            self.risk_list.push(HwRisk {
                code,
                change_id: id.clone(),
                message,
            });
        }
        self.changes.push(HwChange {
            id,
            op,
            before,
            after,
        });
        Ok(())
    }
}

fn to_val<T: Serialize>(v: &T) -> Value {
    serde_json::to_value(v).unwrap_or(Value::Null)
}

/// Compute the change set that turns `current` into `desired`. Validates the spec first.
///
/// Order: deletes first, reverse dependency order (unassign → delete IO system → disconnect → delete subnet →
/// unplug → delete device), then creates (create device → plug → set attributes → create subnet → connect →
/// create IO system → assign). Within a step, objects sort by name / position.
pub fn plan(current: &HwState, desired: &HwPlanSpec, project_hash: &str) -> Result<HwPlan, Vec<HwIssue>> {
    let issues = validate(desired);
    if !issues.is_empty() {
        return Err(issues);
    }
    let n = desired.normalize();
    let cur = current.canonical();
    let mut b = Builder {
        w: cur.clone(),
        changes: vec![],
        risks: vec![],
        risk_list: vec![],
    };

    // ---------------- deletes: decide everything on the current state ----------------
    let mut recreate: BTreeSet<String> = BTreeSet::new();
    let mut delete_devices: BTreeSet<String> = BTreeSet::new();
    for d in &cur.devices {
        match n.devices.get(&d.name) {
            Some(nd) if nd.type_identifier != d.type_identifier => {
                recreate.insert(d.name.clone());
                delete_devices.insert(d.name.clone());
            }
            Some(_) => {}
            None if n.prune => {
                delete_devices.insert(d.name.clone());
            }
            None => {}
        }
    }
    let mut delete_subnets: BTreeSet<String> = BTreeSet::new();
    for s in &cur.subnets {
        match n.subnets.get(&s.name) {
            Some(k) if *k != s.kind => {
                delete_subnets.insert(s.name.clone());
            }
            None if n.prune => {
                delete_subnets.insert(s.name.clone());
            }
            _ => {}
        }
    }
    let kept = |dev: &str| !delete_devices.contains(dev);
    // Interfaces of kept devices that must move to another subnet.
    let mut disconnects: BTreeMap<InterfaceRef, String> = BTreeMap::new();
    for (dname, nd) in &n.devices {
        if !kept(dname) {
            continue;
        }
        for (iname, ni) in &nd.interfaces {
            let r = InterfaceRef::new(dname, iname);
            if let (Some(want), Some(have)) = (&ni.subnet, cur.subnet_of(&r))
                && want != have
                && !delete_subnets.contains(have)
            {
                disconnects.insert(r, have.to_string());
            }
        }
    }
    let mut delete_io: BTreeSet<String> = BTreeSet::new();
    for io in &cur.io_systems {
        let reason = match n.io_systems.get(&io.name) {
            None if n.prune => true,
            Some(nio) => nio.controller != io.controller || nio.subnet.as_deref() != Some(io.subnet.as_str()),
            None => false,
        } || !kept(&io.controller.device)
            || delete_subnets.contains(&io.subnet)
            || disconnects.contains_key(&io.controller)
            || n.io_systems
                .iter()
                .any(|(x, nio)| *x != io.name && nio.controller == io.controller);
        if reason {
            delete_io.insert(io.name.clone());
        }
    }
    let mut unassigns: Vec<(InterfaceRef, String)> = vec![];
    for io in &cur.io_systems {
        if delete_io.contains(&io.name) {
            continue;
        }
        for m in &io.members {
            if !kept(&m.device) {
                continue;
            }
            let wanted_elsewhere = n
                .devices
                .get(&m.device)
                .and_then(|d| d.interfaces.get(&m.interface))
                .and_then(|i| i.io_member.as_ref())
                .is_some_and(|x| *x != io.name);
            if wanted_elsewhere || disconnects.contains_key(m) {
                unassigns.push((m.clone(), io.name.clone()));
            }
        }
    }
    unassigns.sort();
    let mut unplugs: Vec<(String, u32, u32, bool)> = vec![]; // (device, rack, slot, replaced)
    for d in &cur.devices {
        let Some(nd) = n.devices.get(&d.name) else {
            continue;
        };
        if !kept(&d.name) {
            continue;
        }
        for it in d.items.iter().filter(|i| !i.built_in) {
            match nd.modules.get(&(it.rack, it.slot)) {
                Some(m) if it.type_identifier.as_deref() != Some(m.type_identifier.as_str()) => {
                    unplugs.push((d.name.clone(), it.rack, it.slot, true))
                }
                None if n.prune => unplugs.push((d.name.clone(), it.rack, it.slot, false)),
                _ => {}
            }
        }
    }

    for (r, io) in unassigns {
        b.risk(risks::LEAVE_IO_SYSTEM, format!("`{r}` leaves IO system `{io}`"));
        let op = HwOp::UnassignFromIoSystem {
            device: r.device,
            interface: r.interface,
            io_system: io.clone(),
        };
        b.push(op, json!({ "io_system": io }), Value::Null)?;
    }
    for io in &delete_io {
        let before = to_val(&cur.io_system(io));
        b.risk(
            risks::DELETE_IO_SYSTEM,
            format!("IO system `{io}` is deleted; its IO devices are released"),
        );
        b.push(
            HwOp::DeleteIoSystem {
                io_system: io.clone(),
            },
            before,
            Value::Null,
        )?;
    }
    for (r, s) in &disconnects {
        let op = HwOp::DisconnectInterface {
            device: r.device.clone(),
            interface: r.interface.clone(),
            subnet: s.clone(),
        };
        b.push(op, json!({ "subnet": s }), Value::Null)?;
    }
    for s in &delete_subnets {
        let before = to_val(&cur.subnet(s));
        b.risk(
            risks::DELETE_SUBNET,
            format!("subnet `{s}` is deleted; attached interfaces are disconnected"),
        );
        b.push(HwOp::DeleteSubnet { subnet: s.clone() }, before, Value::Null)?;
    }
    for (d, rack, slot, replaced) in unplugs {
        let before = to_val(
            &cur.device(&d)
                .and_then(|x| x.items.iter().find(|i| i.rack == rack && i.slot == slot)),
        );
        if replaced {
            b.risk(
                risks::REPLACE_MODULE,
                format!("module at `{d}` rack {rack} slot {slot} is replaced (other type)"),
            );
        } else {
            b.risk(
                risks::UNPLUG_MODULE,
                format!("module at `{d}` rack {rack} slot {slot} is removed (prune)"),
            );
        }
        b.push(
            HwOp::UnplugModule {
                device: d,
                rack,
                slot,
            },
            before,
            Value::Null,
        )?;
    }
    for d in &delete_devices {
        let before = to_val(&cur.device(d));
        if recreate.contains(d) {
            b.risk(
                risks::RECREATE_DEVICE,
                format!("device `{d}` changes type: deleted and recreated"),
            );
        } else {
            b.risk(risks::DELETE_DEVICE, format!("device `{d}` is deleted (prune)"));
        }
        b.push(HwOp::DeleteDevice { device: d.clone() }, before, Value::Null)?;
    }

    creates(&mut b, &n, &cur)?;

    let plan_id = compute_plan_id(project_hash, &b.changes);
    Ok(HwPlan {
        plan_id,
        project_hash: project_hash.to_string(),
        changes: b.changes,
        risks: b.risk_list,
    })
}

fn creates(b: &mut Builder, n: &NormSpec, cur: &HwState) -> Result<(), Vec<HwIssue>> {
    // 1. devices
    for (name, nd) in &n.devices {
        if b.w.device(name).is_none() {
            let op = HwOp::CreateDevice {
                device: name.clone(),
                type_identifier: nd.type_identifier.clone(),
            };
            b.push(
                op,
                Value::Null,
                json!({ "name": name, "type_identifier": nd.type_identifier }),
            )?;
        }
    }
    // 2. modules
    for (name, nd) in &n.devices {
        for (&(rack, slot), m) in &nd.modules {
            let existing =
                b.w.device(name)
                    .and_then(|d| d.items.iter().find(|i| i.rack == rack && i.slot == slot));
            match existing {
                None => {
                    let op = HwOp::PlugModule {
                        device: name.clone(),
                        rack,
                        slot,
                        type_identifier: m.type_identifier.clone(),
                        name: m.name.clone(),
                    };
                    let after = json!({ "rack": rack, "slot": slot, "type_identifier": m.type_identifier, "name": m.name });
                    b.push(op, Value::Null, after)?;
                }
                Some(it) if it.type_identifier.as_deref() != Some(m.type_identifier.as_str()) => {
                    return Err(vec![HwIssue::new(
                        codes::SLOT_OCCUPIED_BY_BUILT_IN,
                        format!("$.devices[?(@.name=='{name}')].modules[?(@.slot=={slot})]"),
                        format!(
                            "device `{name}` rack {rack} slot {slot} holds built-in `{}` ({}); it cannot be replaced",
                            it.name,
                            it.type_identifier.as_deref().unwrap_or("?")
                        ),
                    )]);
                }
                Some(_) => {}
            }
        }
    }
    // 3. attributes: device, modules, interfaces
    for (name, nd) in &n.devices {
        let have = b.w.device(name).map(|d| d.attributes.clone()).unwrap_or_default();
        set_attrs(
            b,
            AttrTarget::Device { device: name.clone() },
            &have,
            &nd.attributes,
            false,
            false,
        )?;
        for (&(rack, slot), m) in &nd.modules {
            let item =
                b.w.device(name)
                    .and_then(|d| d.items.iter().find(|i| i.rack == rack && i.slot == slot));
            let (mut have, item_name) = item
                .map(|i| (i.attributes.clone(), i.name.clone()))
                .unwrap_or_default();
            have.insert(attr::NAME.into(), item_name.into());
            let mut want = m.attributes.clone();
            if let Some(nm) = &m.name {
                want.insert(attr::NAME.into(), nm.clone().into());
            }
            set_attrs(
                b,
                AttrTarget::Module {
                    device: name.clone(),
                    rack,
                    slot,
                },
                &have,
                &want,
                false,
                false,
            )?;
        }
        for (iname, ni) in &nd.interfaces {
            let have =
                b.w.device(name)
                    .and_then(|d| d.interfaces.iter().find(|i| &i.name == iname))
                    .map(|i| i.attributes.clone())
                    .unwrap_or_default();
            // Risk when the interface takes part in an IO system now (in the current project).
            let r = InterfaceRef::new(name, iname);
            let in_io = cur.in_io_system(&r);
            let target = AttrTarget::Interface {
                device: name.clone(),
                interface: iname.clone(),
            };
            set_attrs(b, target, &have, &ni.attributes, in_io, true)?;
        }
    }
    // 4. subnets
    for (s, kind) in &n.subnets {
        if b.w.subnet(s).is_none() {
            b.push(
                HwOp::CreateSubnet {
                    subnet: s.clone(),
                    kind: *kind,
                },
                Value::Null,
                json!({ "name": s, "type": kind }),
            )?;
        }
    }
    // 5. connections
    for (name, nd) in &n.devices {
        for (iname, ni) in &nd.interfaces {
            let Some(want) = &ni.subnet else { continue };
            let r = InterfaceRef::new(name, iname);
            if b.w.subnet_of(&r) != Some(want.as_str()) {
                let op = HwOp::ConnectInterface {
                    device: name.clone(),
                    interface: iname.clone(),
                    subnet: want.clone(),
                };
                b.push(op, Value::Null, json!({ "subnet": want }))?;
            }
        }
    }
    // 6. IO systems
    for (x, nio) in &n.io_systems {
        if b.w.io_system(x).is_none() {
            let subnet = nio.subnet.clone().unwrap_or_default();
            let after = json!({ "name": x, "controller": nio.controller, "subnet": subnet });
            let op = HwOp::CreateIoSystem {
                io_system: x.clone(),
                controller: nio.controller.clone(),
                subnet,
            };
            b.push(op, Value::Null, after)?;
        }
    }
    // 7. assignments
    for (name, nd) in &n.devices {
        for (iname, ni) in &nd.interfaces {
            let Some(x) = &ni.io_member else { continue };
            let r = InterfaceRef::new(name, iname);
            if b.w.io_system_of_member(&r) != Some(x.as_str()) {
                let op = HwOp::AssignToIoSystem {
                    device: name.clone(),
                    interface: iname.clone(),
                    io_system: x.clone(),
                };
                b.push(op, Value::Null, json!({ "io_system": x }))?;
            }
        }
    }
    Ok(())
}

fn set_attrs(
    b: &mut Builder,
    target: AttrTarget,
    have: &Attributes,
    want: &Attributes,
    in_io_system: bool,
    is_interface: bool,
) -> Result<(), Vec<HwIssue>> {
    let mut before = serde_json::Map::new();
    let mut after = Attributes::new();
    for (k, v) in want {
        let old = have.get(k);
        if old != Some(v) {
            before.insert(k.clone(), old.cloned().unwrap_or(Value::Null));
            after.insert(k.clone(), v.clone());
            if is_interface && in_io_system && old.is_some() {
                if k == attr::IP_ADDRESS || k == attr::SUBNET_MASK {
                    b.risk(
                        risks::IP_CHANGE_IN_IO_SYSTEM,
                        format!("{target}: `{k}` changes on an interface in an IO system"),
                    );
                } else if k == attr::PN_NAME {
                    b.risk(
                        risks::PN_NAME_CHANGE_IN_IO_SYSTEM,
                        format!("{target}: PROFINET name changes on an interface in an IO system"),
                    );
                }
            }
        }
    }
    if after.is_empty() {
        return Ok(());
    }
    let after_val = to_val(&after);
    b.push(
        HwOp::SetAttributes {
            target,
            attributes: after,
        },
        Value::Object(before),
        after_val,
    )
}
