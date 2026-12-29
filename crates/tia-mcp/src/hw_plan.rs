//! `tia_hw(action=plan|apply)` (SPEC §5.5, §7.3, ADR-0011, AC-063): the worker side of the pure
//! `tia-hw` core.
//!
//! * **Read** (`read_state`): `hw.list_devices`, `hw.get_attributes` (interface nodes, and the device /
//!   module attributes the spec names) and `hw.list_subnets`, mapped onto [`tia_hw::HwState`] plus an
//!   index of the real object paths ([`HwIndex`]).
//! * **Mapping** (docs/verified-facts.md, M3 hardware): a device's type is the type identifier of its head
//!   item (classification `CPU` / `HM`; the device itself is a `System:Device.*` container); modules are the
//!   device-level items (a module plugged into `Rack_0` / `Rail_0` is listed by the device) except racks
//!   (`System:Rack.*`, `Rack_<n>`, `Rail_<n>`), at rack 0 and slot = `PositionNumber`; the head item counts as
//!   built-in; interfaces are the items with the `NetworkInterface` service in path order, labelled `X1`,
//!   `X2`, ... **[VERIFY]** (no Openness label attribute is used); interface attributes are node attributes
//!   (`ip_address` → `Address`, `subnet_mask` → `SubnetMask`, `pn_name` → `PnDeviceNameAutoGeneration=false`
//!   then `PnDeviceName`; any other snake_case key → its PascalCase Openness name).
//! * **Plan hash**: sha256 over the worker's `project.hash` and the re-read `HwState` fingerprint (the worker
//!   hash does not cover attribute values or connections), so an interleaved write of an IP address, a
//!   connection or a membership makes a plan `PLAN_STALE`.
//! * **Apply**: working copy, freshness check, snapshot, then [`WorkerExecutor`] (one or two worker calls per
//!   change), hardware compile of every spec device, re-read and oracle; any failure, compile error or
//!   mismatch restores the snapshot.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tia_hw::{
    ApplyReport, AsyncHwExecutor, AttrTarget, Attributes, Device, DeviceItem, ExecError, ExecFuture, HwOp,
    HwPlan, HwPlanSpec, HwState, Interface, InterfaceRef, IoSystem, Mismatch, Subnet, SubnetKind, attr,
};
use tia_protocol::methods::rpc;
use tia_protocol::{
    CapabilityStatus, CompileParams, CompileResult, DeletePathParams, Diagnostic, EmptyParams, ErrorCode,
    HwAssignIoSystemParams, HwAttributeValue, HwConnectParams, HwCreateDeviceParams, HwCreateIoSystemParams,
    HwCreateSubnetParams, HwDeviceInfo, HwGetAttributesParams, HwInterfaceWriteParams, HwListParams,
    HwPlugModuleParams, HwRenameParams, HwScope, HwSetAttributesParams, ObjectPath, SafetyClass,
    SnapshotRestoreParams,
};
use tia_supervisor::WorkerConnection;

use crate::core::{Core, rpc_call};
use crate::respond::{ToolError, ToolOutput, ToolResult};

/// Plans kept per session (oldest evicted first).
pub(crate) const MAX_PLANS: usize = 16;
const DEVICES: &str = "Devices";

// ---------------------------------------------------------------------------------------------
// Plan store

#[derive(Debug, Clone)]
pub(crate) struct StoredPlan {
    pub plan: HwPlan,
    pub spec: HwPlanSpec,
    /// Worker `project.hash` the plan was computed on.
    pub worker_hash: String,
}

/// Bounded store of computed plans by `plan_id`.
#[derive(Debug, Default)]
pub(crate) struct PlanStore {
    plans: VecDeque<StoredPlan>,
}

impl PlanStore {
    pub fn insert(&mut self, p: StoredPlan) {
        self.plans.retain(|x| x.plan.plan_id != p.plan.plan_id);
        self.plans.push_back(p);
        while self.plans.len() > MAX_PLANS {
            self.plans.pop_front();
        }
    }

    pub fn get(&self, id: &str) -> Option<StoredPlan> {
        self.plans.iter().find(|p| p.plan.plan_id == id).cloned()
    }

    pub fn remove(&mut self, id: &str) {
        self.plans.retain(|p| p.plan.plan_id != id);
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.plans.len()
    }
}

// ---------------------------------------------------------------------------------------------
// Mapping between the tia-hw model and the worker's objects

/// Real paths of one device.
#[derive(Debug, Clone, Default)]
pub(crate) struct DevIndex {
    /// Rack / rail items by rack number.
    pub racks: BTreeMap<u32, ObjectPath>,
    /// Module items by (rack, slot).
    pub modules: BTreeMap<(u32, u32), ObjectPath>,
    /// Interface items by label (`X1`, ...).
    pub ifaces: BTreeMap<String, ObjectPath>,
}

/// Real paths of the objects of an [`HwState`].
#[derive(Debug, Clone, Default)]
pub(crate) struct HwIndex {
    pub devices: BTreeMap<String, DevIndex>,
    pub subnets: BTreeMap<String, ObjectPath>,
    pub io_systems: BTreeMap<String, ObjectPath>,
}

impl HwIndex {
    fn iface_ref(&self, path: &ObjectPath) -> Option<InterfaceRef> {
        self.devices.iter().find_map(|(d, di)| {
            di.ifaces
                .iter()
                .find(|(_, p)| *p == path)
                .map(|(l, _)| InterfaceRef::new(d, l))
        })
    }
}

fn path(segments: &[&str]) -> Result<ObjectPath, ToolError> {
    ObjectPath::from_segments(segments.iter().copied())
        .map_err(|e| ToolError::validation(format!("invalid name in {segments:?}: {e}")))
}

/// snake_case attribute key → Openness attribute name (`pn_device_number` → `PnDeviceNumber`).
pub(crate) fn openness_name(key: &str) -> String {
    key.split('_')
        .map(|w| {
            let mut c = w.chars();
            c.next()
                .map(|f| f.to_ascii_uppercase().to_string() + c.as_str())
                .unwrap_or_default()
        })
        .collect()
}

/// Rack number of a device-level item that is a rack / rail, else `None`.
fn rack_number(name: &str, type_identifier: Option<&str>) -> Option<u32> {
    let numbered = ["Rack_", "Rail_"]
        .iter()
        .find_map(|p| name.strip_prefix(p))
        .and_then(|n| n.parse::<u32>().ok());
    if numbered.is_some() {
        return numbered;
    }
    type_identifier
        .is_some_and(|t| t.starts_with("System:Rack"))
        .then_some(0)
}

/// Map one listed device; `notes` collects what could not be mapped.
pub(crate) fn map_device(info: &HwDeviceInfo, notes: &mut Vec<String>) -> (Device, DevIndex) {
    let mut idx = DevIndex::default();
    let depth = info.path.segments().len();
    let top: Vec<_> = info
        .items
        .iter()
        .filter(|i| i.path.segments().len() == depth + 1)
        .collect();
    let head = top
        .iter()
        .find(|i| matches!(i.classification.as_deref(), Some("CPU" | "HM")))
        .map(|i| i.path.clone());
    let mut items = Vec::new();
    for it in &top {
        if let Some(r) = rack_number(&it.name, it.type_identifier.as_deref()) {
            idx.racks.entry(r).or_insert_with(|| it.path.clone());
            continue;
        }
        let Some(pos) = it.position.and_then(|p| u32::try_from(p).ok()) else {
            notes.push(format!(
                "`{}` has no plug position: not mapped as a module",
                it.path
            ));
            continue;
        };
        if idx.modules.contains_key(&(0, pos)) {
            notes.push(format!(
                "`{}` shares position {pos} with another item: not mapped as a module",
                it.path
            ));
            continue;
        }
        idx.modules.insert((0, pos), it.path.clone());
        items.push(DeviceItem {
            name: it.name.clone(),
            rack: 0,
            slot: pos,
            type_identifier: it.type_identifier.clone(),
            built_in: it.built_in || head.as_ref() == Some(&it.path),
            attributes: Attributes::new(),
            children: vec![],
        });
    }
    let mut ifaces: Vec<_> = info.items.iter().filter(|i| i.network_interface).collect();
    // Labels X1, X2, ... by (owner item, PositionNumber, path) [VERIFY]: no Openness label attribute is read.
    ifaces.sort_by_key(|i| (i.path.parent(), i.position, i.path.clone()));
    let mut interfaces = Vec::new();
    for (n, it) in ifaces.iter().enumerate() {
        let label = format!("X{}", n + 1);
        idx.ifaces.insert(label.clone(), it.path.clone());
        interfaces.push(Interface {
            name: label,
            attributes: Attributes::new(),
        });
    }
    let type_identifier = head
        .as_ref()
        .and_then(|h| top.iter().find(|i| &i.path == h))
        .and_then(|i| i.type_identifier.clone())
        .or_else(|| info.type_identifier.clone())
        .unwrap_or_default();
    let dev = Device {
        name: info.name.clone(),
        type_identifier,
        items,
        interfaces,
        attributes: Attributes::new(),
    };
    (dev, idx)
}

/// Interface names in a spec may be a label (`X1`) or the interface item's own name (`PROFINET interface_1`,
/// a path below the device such as `HW_CPU/PROFINET interface_1` also works); names of existing items are
/// replaced by their label so the plan and the oracle compare like with like.
pub(crate) fn normalize_spec(spec: &HwPlanSpec, index: &HwIndex) -> HwPlanSpec {
    let label = |device: &str, name: &str| -> Option<String> {
        let di = index.devices.get(device)?;
        if di.ifaces.contains_key(name) {
            return None;
        }
        di.ifaces.iter().find_map(|(l, p)| {
            let segs = p.segments();
            let rel = segs.get(2..).map(|s| s.join("/")).unwrap_or_default();
            (p.name() == name || rel == name).then(|| l.clone())
        })
    };
    let mut out = spec.clone();
    for d in &mut out.devices {
        for i in &mut d.interfaces {
            if let Some(l) = label(&d.name, &i.name) {
                i.name = l;
            }
        }
    }
    for io in &mut out.io_systems {
        if let Some(l) = label(&io.controller.device, &io.controller.interface) {
            io.controller.interface = l;
        }
    }
    out
}
fn subnet_kind(net_type: Option<&str>, type_identifier: Option<&str>) -> Option<SubnetKind> {
    let t = net_type.map(str::to_ascii_lowercase).or_else(|| {
        type_identifier
            .and_then(|t| t.strip_prefix("System:Subnet."))
            .map(str::to_ascii_lowercase)
    })?;
    match t.as_str() {
        "ethernet" | "profinet" => Some(SubnetKind::Profinet),
        "profibus" => Some(SubnetKind::Profibus),
        "mpi" => Some(SubnetKind::Mpi),
        "asi" => Some(SubnetKind::Asi),
        _ => None,
    }
}

fn subnet_type_identifier(kind: SubnetKind) -> &'static str {
    match kind {
        SubnetKind::Profinet => "System:Subnet.Ethernet",
        SubnetKind::Profibus => "System:Subnet.Profibus",
        SubnetKind::Mpi => "System:Subnet.Mpi",
        SubnetKind::Asi => "System:Subnet.Asi",
    }
}

/// Keys of the spec's attributes per target (what the reader must fetch besides the well-known ones).
#[derive(Default)]
struct Wanted {
    device: BTreeMap<String, BTreeSet<String>>,
    module: BTreeMap<(String, u32, u32), BTreeSet<String>>,
    iface: BTreeMap<(String, String), BTreeSet<String>>,
}

fn wanted(spec: &HwPlanSpec) -> Wanted {
    let mut w = Wanted::default();
    for d in &spec.devices {
        if !d.attributes.is_empty() {
            w.device
                .entry(d.name.clone())
                .or_default()
                .extend(d.attributes.keys().cloned());
        }
        for m in &d.modules {
            if !m.attributes.is_empty() {
                w.module
                    .entry((d.name.clone(), m.rack, m.slot))
                    .or_default()
                    .extend(m.attributes.keys().cloned());
            }
        }
        for i in &d.interfaces {
            w.iface
                .entry((d.name.clone(), i.name.clone()))
                .or_default()
                .extend(i.attributes.keys().cloned());
        }
    }
    w
}

/// Read the named attributes (snake_case keys); keys the object does not have are left out.
async fn read_attrs(
    w: &dyn WorkerConnection,
    path: &ObjectPath,
    scope: HwScope,
    keys: &BTreeSet<String>,
) -> Result<Attributes, ToolError> {
    let mut out = Attributes::new();
    if keys.is_empty() {
        return Ok(out);
    }
    let names: Vec<String> = keys.iter().map(|k| openness_name(k)).collect();
    let p = HwGetAttributesParams {
        path: path.clone(),
        scope,
        index: 0,
        service: None,
        names: Some(names.clone()),
    };
    let values = match rpc_call::<rpc::HwGetAttributes>(w, &p).await {
        Ok(r) => r.values,
        // One unknown name fails the whole read: read them one by one.
        Err(e) if e.code == ErrorCode::NotFound || e.code == ErrorCode::UnsupportedByApi => {
            let mut v = BTreeMap::new();
            for n in names {
                let one = HwGetAttributesParams {
                    names: Some(vec![n]),
                    ..p.clone()
                };
                if let Ok(r) = rpc_call::<rpc::HwGetAttributes>(w, &one).await {
                    v.extend(r.values);
                }
            }
            v
        }
        Err(e) => return Err(e),
    };
    for k in keys {
        if let Some(v) = values.get(&openness_name(k)) {
            out.insert(k.clone(), v.clone());
        }
    }
    Ok(out)
}

/// Node attributes of an interface: the well-known keys plus `extra` (snake_case).
async fn read_iface_attrs(
    w: &dyn WorkerConnection,
    path: &ObjectPath,
    extra: Option<&BTreeSet<String>>,
) -> Result<Attributes, ToolError> {
    let p = HwGetAttributesParams {
        path: path.clone(),
        scope: HwScope::Node,
        index: 0,
        service: None,
        names: None,
    };
    let values = rpc_call::<rpc::HwGetAttributes>(w, &p).await?.values;
    let mut out = Attributes::new();
    for (k, n) in [
        (attr::IP_ADDRESS, "Address"),
        (attr::SUBNET_MASK, "SubnetMask"),
        (attr::PN_NAME, "PnDeviceName"),
    ] {
        if let Some(v) = values.get(n) {
            out.insert(k.into(), v.clone());
        }
    }
    for k in extra.into_iter().flatten() {
        if let Some(v) = values.get(&openness_name(k)) {
            out.insert(k.clone(), v.clone());
        }
    }
    Ok(out)
}

/// What [`read_state`] found.
pub(crate) struct ReadState {
    pub state: HwState,
    pub index: HwIndex,
    pub notes: Vec<String>,
    /// The spec with interface item names replaced by their labels (see [`normalize_spec`]).
    pub spec: HwPlanSpec,
    /// Worker `project.hash`.
    pub worker_hash: String,
    /// Plan / staleness hash (worker `project.hash` + state fingerprint).
    pub hash: String,
}

/// Read the project's hardware as an [`HwState`] (attributes as far as `spec` manages them).
pub(crate) async fn read_state(w: &dyn WorkerConnection, spec: &HwPlanSpec) -> Result<ReadState, ToolError> {
    let list = rpc_call::<rpc::HwListDevices>(w, &HwListParams { device: None }).await?;
    if list.truncated {
        return Err(ToolError::validation(
            "the project has more device items than one hardware listing returns; plan / apply cannot see them all",
        )
        .with_hint("plan smaller changes with the single-object tia_hw actions"));
    }
    let mut notes = Vec::new();
    let mut state = HwState::default();
    let mut index = HwIndex::default();
    for info in &list.devices {
        let (dev, idx) = map_device(info, &mut notes);
        index.devices.insert(dev.name.clone(), idx);
        state.devices.push(dev);
    }
    let spec = normalize_spec(spec, &index);
    let want = wanted(&spec);
    let managed: BTreeSet<&str> = spec.devices.iter().map(|d| d.name.as_str()).collect();
    for (dev, info) in state.devices.iter_mut().zip(&list.devices) {
        if !managed.contains(dev.name.as_str()) {
            continue;
        }
        let idx = &index.devices[&dev.name];
        for itf in &mut dev.interfaces {
            let p = &idx.ifaces[&itf.name];
            let extra = want.iface.get(&(dev.name.clone(), itf.name.clone()));
            itf.attributes = read_iface_attrs(w, p, extra).await?;
        }
        if let Some(keys) = want.device.get(&dev.name) {
            dev.attributes = read_attrs(w, &info.path, HwScope::Item, keys).await?;
        }
        for it in &mut dev.items {
            if let Some(keys) = want.module.get(&(dev.name.clone(), it.rack, it.slot)) {
                let p = &idx.modules[&(it.rack, it.slot)];
                it.attributes = read_attrs(w, p, HwScope::Item, keys).await?;
            }
        }
    }
    let nets = rpc_call::<rpc::HwListSubnets>(w, &EmptyParams {}).await?;
    for s in &nets.subnets {
        let Some(kind) = subnet_kind(s.net_type.as_deref(), s.type_identifier.as_deref()) else {
            notes.push(format!(
                "subnet `{}` has an unsupported type ({}): not managed by plan / apply",
                s.name,
                s.net_type
                    .as_deref()
                    .or(s.type_identifier.as_deref())
                    .unwrap_or("?")
            ));
            continue;
        };
        index.subnets.insert(s.name.clone(), s.path.clone());
        let interfaces = s
            .nodes
            .iter()
            .filter_map(|n| index.iface_ref(&n.interface))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        state.subnets.push(Subnet {
            name: s.name.clone(),
            kind,
            interfaces,
        });
        for io in &s.io_systems {
            let Some(controller) = io.controller.as_ref().and_then(|c| index.iface_ref(c)) else {
                notes.push(format!(
                    "IO system `{}` has no known controller interface: not managed by plan / apply",
                    io.path
                ));
                continue;
            };
            index.io_systems.insert(io.name.clone(), io.path.clone());
            state.io_systems.push(IoSystem {
                name: io.name.clone(),
                controller,
                subnet: s.name.clone(),
                members: io.devices.iter().filter_map(|d| index.iface_ref(d)).collect(),
            });
        }
    }
    let worker_hash = rpc_call::<rpc::ProjectHash>(w, &EmptyParams {}).await?.hash;
    let hash = plan_hash(&worker_hash, &state);
    Ok(ReadState {
        state,
        index,
        notes,
        spec,
        worker_hash,
        hash,
    })
}

/// `sha256("tia-hw-plan-v1\n" + project.hash + "\n" + HwState fingerprint)`.
pub(crate) fn plan_hash(worker_hash: &str, state: &HwState) -> String {
    let mut h = Sha256::new();
    h.update(b"tia-hw-plan-v1\n");
    h.update(worker_hash.as_bytes());
    h.update(b"\n");
    h.update(state.fingerprint().as_bytes());
    hex::encode(h.finalize())
}

/// Safety class of one change: deletes are X, the rest W.
pub(crate) fn change_class(op: &HwOp) -> SafetyClass {
    match op {
        HwOp::DeleteDevice { .. }
        | HwOp::UnplugModule { .. }
        | HwOp::DeleteSubnet { .. }
        | HwOp::DeleteIoSystem { .. } => SafetyClass::X,
        _ => SafetyClass::W,
    }
}

/// A plan with a class-X change or a risk needs `confirm:true` to apply.
pub(crate) fn needs_confirm(plan: &HwPlan) -> bool {
    !plan.risks.is_empty() || plan.changes.iter().any(|c| change_class(&c.op) == SafetyClass::X)
}

// ---------------------------------------------------------------------------------------------
// Executor: one change → worker calls

fn exec_err(e: ToolError) -> ExecError {
    ExecError::new(e.code.as_str(), e.message)
}

fn missing(what: String) -> ExecError {
    ExecError::new(ErrorCode::NotFound.as_str(), what)
}

/// Text of a failed apply without backup (edit strategy direct, ADR-0020).
pub(crate) const NO_BACKUP_TEXT: &str = "NOT ROLLED BACK: no backup was taken (edit strategy direct, operation below the \
     backup threshold): the changes done so far stay in the open project, not saved; Edit > Undo (Ctrl+Z) in TIA \
     Portal reverts them, one undo step per change";

/// Runs plan changes through the worker's `hw.*` methods; rollback restores the pre-apply snapshot.
pub(crate) struct WorkerExecutor<'a> {
    pub w: &'a dyn WorkerConnection,
    pub index: HwIndex,
    /// Pre-apply snapshot (copy) or backup (direct); None = no backup (direct, small plan).
    pub snapshot_id: Option<String>,
}

impl WorkerExecutor<'_> {
    fn dev(&self, d: &str) -> Result<&DevIndex, ExecError> {
        self.index
            .devices
            .get(d)
            .ok_or_else(|| missing(format!("device `{d}`")))
    }

    /// Interface item by label (`X1`), item name or path below the device (see [`normalize_spec`]).
    fn iface(&self, d: &str, label: &str) -> Result<ObjectPath, ExecError> {
        let di = self.dev(d)?;
        if let Some(p) = di.ifaces.get(label) {
            return Ok(p.clone());
        }
        di.ifaces
            .values()
            .find(|p| {
                p.name() == label || p.segments().get(2..).map(|s| s.join("/")).as_deref() == Some(label)
            })
            .cloned()
            .ok_or_else(|| {
                missing(format!(
                    "interface `{d}/{label}` (labels X1, X2, ... or the interface item's name)"
                ))
            })
    }

    fn module(&self, d: &str, rack: u32, slot: u32) -> Result<ObjectPath, ExecError> {
        self.dev(d)?
            .modules
            .get(&(rack, slot))
            .cloned()
            .ok_or_else(|| missing(format!("module `{d}` rack {rack} slot {slot}")))
    }

    /// Re-list one device and replace its index entry.
    async fn refresh(&mut self, device: &str) -> Result<(), ExecError> {
        let p = path(&[DEVICES, device]).map_err(exec_err)?;
        let r = rpc_call::<rpc::HwListDevices>(self.w, &HwListParams { device: Some(p) })
            .await
            .map_err(exec_err)?;
        let mut notes = Vec::new();
        match r.devices.first() {
            Some(info) => {
                let (_, idx) = map_device(info, &mut notes);
                self.index.devices.insert(device.to_owned(), idx);
            }
            None => {
                self.index.devices.remove(device);
            }
        }
        Ok(())
    }

    async fn set(
        &self,
        path: ObjectPath,
        scope: HwScope,
        values: Vec<HwAttributeValue>,
    ) -> Result<(), ExecError> {
        if values.is_empty() {
            return Ok(());
        }
        let p = HwSetAttributesParams {
            path,
            scope,
            index: 0,
            service: None,
            values,
            dry_run: false,
        };
        rpc_call::<rpc::HwSetAttributes>(self.w, &p)
            .await
            .map_err(exec_err)?;
        Ok(())
    }

    async fn run(&mut self, op: &HwOp) -> Result<(), ExecError> {
        let w = self.w;
        match op {
            HwOp::CreateDevice {
                device,
                type_identifier,
            } => {
                let p = HwCreateDeviceParams {
                    type_identifier: type_identifier.clone(),
                    name: device.clone(),
                    item_name: None,
                    empty: false,
                    dry_run: false,
                };
                let r = rpc_call::<rpc::HwCreateDevice>(w, &p).await.map_err(exec_err)?;
                match r.device {
                    Some(info) => {
                        let (_, idx) = map_device(&info, &mut Vec::new());
                        self.index.devices.insert(device.clone(), idx);
                    }
                    None => self.refresh(device).await?,
                }
            }
            HwOp::DeleteDevice { device } => {
                let p = path(&[DEVICES, device]).map_err(exec_err)?;
                rpc_call::<rpc::HwDeleteDevice>(
                    w,
                    &DeletePathParams {
                        path: p,
                        dry_run: false,
                    },
                )
                .await
                .map_err(exec_err)?;
                self.index.devices.remove(device);
            }
            HwOp::PlugModule {
                device,
                rack,
                slot,
                type_identifier,
                name,
            } => {
                let parent = self
                    .dev(device)?
                    .racks
                    .get(rack)
                    .cloned()
                    .ok_or_else(|| missing(format!("rack {rack} of device `{device}`")))?;
                let position = i32::try_from(*slot)
                    .map_err(|_| ExecError::new(ErrorCode::ValidationFailed.as_str(), "slot out of range"))?;
                let p = HwPlugModuleParams {
                    parent,
                    type_identifier: type_identifier.clone(),
                    name: name.clone().unwrap_or_else(|| format!("Module_{rack}_{slot}")),
                    position,
                    dry_run: false,
                };
                rpc_call::<rpc::HwPlugModule>(w, &p).await.map_err(exec_err)?;
                self.refresh(device).await?;
            }
            HwOp::UnplugModule { device, rack, slot } => {
                let p = self.module(device, *rack, *slot)?;
                rpc_call::<rpc::HwUnplug>(
                    w,
                    &DeletePathParams {
                        path: p,
                        dry_run: false,
                    },
                )
                .await
                .map_err(exec_err)?;
                self.refresh(device).await?;
            }
            HwOp::SetAttributes { target, attributes } => self.set_attributes(target, attributes).await?,
            HwOp::CreateSubnet { subnet, kind } => {
                let p = HwCreateSubnetParams {
                    name: subnet.clone(),
                    type_identifier: subnet_type_identifier(*kind).to_owned(),
                    dry_run: false,
                };
                let r = rpc_call::<rpc::HwCreateSubnet>(w, &p).await.map_err(exec_err)?;
                self.index.subnets.insert(subnet.clone(), r.path);
            }
            HwOp::DeleteSubnet { subnet } => {
                let p = self
                    .index
                    .subnets
                    .get(subnet)
                    .cloned()
                    .ok_or_else(|| missing(format!("subnet `{subnet}`")))?;
                rpc_call::<rpc::HwDeleteNetwork>(
                    w,
                    &DeletePathParams {
                        path: p,
                        dry_run: false,
                    },
                )
                .await
                .map_err(exec_err)?;
                self.index.subnets.remove(subnet);
            }
            HwOp::ConnectInterface {
                device,
                interface,
                subnet,
            } => {
                let s = self
                    .index
                    .subnets
                    .get(subnet)
                    .cloned()
                    .ok_or_else(|| missing(format!("subnet `{subnet}`")))?;
                let p = HwConnectParams {
                    path: self.iface(device, interface)?,
                    index: 0,
                    subnet: s,
                    dry_run: false,
                };
                rpc_call::<rpc::HwConnectInterface>(w, &p)
                    .await
                    .map_err(exec_err)?;
            }
            HwOp::DisconnectInterface {
                device, interface, ..
            } => {
                let p = HwInterfaceWriteParams {
                    path: self.iface(device, interface)?,
                    index: 0,
                    dry_run: false,
                };
                rpc_call::<rpc::HwDisconnectInterface>(w, &p)
                    .await
                    .map_err(exec_err)?;
            }
            HwOp::CreateIoSystem {
                io_system,
                controller,
                ..
            } => {
                let p = HwCreateIoSystemParams {
                    path: self.iface(&controller.device, &controller.interface)?,
                    index: 0,
                    name: io_system.clone(),
                    dry_run: false,
                };
                let r = rpc_call::<rpc::HwCreateIoSystem>(w, &p).await.map_err(exec_err)?;
                self.index.io_systems.insert(io_system.clone(), r.path);
            }
            HwOp::DeleteIoSystem { io_system } => {
                let p = self
                    .index
                    .io_systems
                    .get(io_system)
                    .cloned()
                    .ok_or_else(|| missing(format!("IO system `{io_system}`")))?;
                rpc_call::<rpc::HwDeleteNetwork>(
                    w,
                    &DeletePathParams {
                        path: p,
                        dry_run: false,
                    },
                )
                .await
                .map_err(exec_err)?;
                self.index.io_systems.remove(io_system);
            }
            HwOp::AssignToIoSystem {
                device,
                interface,
                io_system,
            } => {
                let io = self
                    .index
                    .io_systems
                    .get(io_system)
                    .cloned()
                    .ok_or_else(|| missing(format!("IO system `{io_system}`")))?;
                let p = HwAssignIoSystemParams {
                    path: self.iface(device, interface)?,
                    index: 0,
                    io_system: io,
                    dry_run: false,
                };
                rpc_call::<rpc::HwAssignToIoSystem>(w, &p)
                    .await
                    .map_err(exec_err)?;
            }
            HwOp::UnassignFromIoSystem {
                device, interface, ..
            } => {
                let p = HwInterfaceWriteParams {
                    path: self.iface(device, interface)?,
                    index: 0,
                    dry_run: false,
                };
                rpc_call::<rpc::HwUnassignFromIoSystem>(w, &p)
                    .await
                    .map_err(exec_err)?;
            }
        }
        Ok(())
    }

    async fn set_attributes(
        &mut self,
        target: &AttrTarget,
        attributes: &Attributes,
    ) -> Result<(), ExecError> {
        let generic = |a: &Attributes, skip: &[&str]| -> Vec<HwAttributeValue> {
            a.iter()
                .filter(|(k, _)| !skip.contains(&k.as_str()))
                .map(|(k, v)| HwAttributeValue {
                    name: openness_name(k),
                    value: v.clone(),
                })
                .collect()
        };
        match target {
            AttrTarget::Device { device } => {
                let p = path(&[DEVICES, device]).map_err(exec_err)?;
                self.set(p, HwScope::Item, generic(attributes, &[])).await
            }
            AttrTarget::Module { device, rack, slot } => {
                let mut p = self.module(device, *rack, *slot)?;
                if let Some(v) = attributes.get(attr::NAME) {
                    let new_name = v.as_str().ok_or_else(|| {
                        ExecError::new(
                            ErrorCode::ValidationFailed.as_str(),
                            "module name must be a string",
                        )
                    })?;
                    let r = rpc_call::<rpc::HwRename>(
                        self.w,
                        &HwRenameParams {
                            path: p.clone(),
                            new_name: new_name.to_owned(),
                            dry_run: false,
                        },
                    )
                    .await
                    .map_err(exec_err)?;
                    p = r.path;
                    self.refresh(device).await?;
                }
                self.set(p, HwScope::Item, generic(attributes, &[attr::NAME]))
                    .await
            }
            AttrTarget::Interface { device, interface } => {
                let p = self.iface(device, interface)?;
                let mut values = Vec::new();
                for (k, n) in [(attr::IP_ADDRESS, "Address"), (attr::SUBNET_MASK, "SubnetMask")] {
                    if let Some(v) = attributes.get(k) {
                        values.push(HwAttributeValue {
                            name: n.into(),
                            value: v.clone(),
                        });
                    }
                }
                if let Some(v) = attributes.get(attr::PN_NAME) {
                    // PnDeviceName is read-only while the automatic generation is on (verified-facts M3).
                    values.push(HwAttributeValue {
                        name: "PnDeviceNameAutoGeneration".into(),
                        value: json!(false),
                    });
                    values.push(HwAttributeValue {
                        name: "PnDeviceName".into(),
                        value: v.clone(),
                    });
                }
                values.extend(generic(
                    attributes,
                    &[attr::IP_ADDRESS, attr::SUBNET_MASK, attr::PN_NAME],
                ));
                self.set(p, HwScope::Node, values).await
            }
        }
    }
}

impl AsyncHwExecutor for WorkerExecutor<'_> {
    fn execute<'a>(&'a mut self, op: &'a HwOp) -> ExecFuture<'a, Result<(), ExecError>> {
        Box::pin(self.run(op))
    }

    fn rollback<'a>(&'a mut self, _done: &'a [String]) -> ExecFuture<'a, Result<(), ExecError>> {
        Box::pin(async move {
            let Some(id) = self.snapshot_id.clone() else {
                return Err(ExecError::new(
                    ErrorCode::ValidationFailed.as_str(),
                    NO_BACKUP_TEXT,
                ));
            };
            rpc_call::<rpc::SnapshotRestore>(
                self.w,
                &SnapshotRestoreParams {
                    snapshot_id: id,
                    dry_run: false,
                },
            )
            .await
            .map(|_| ())
            .map_err(exec_err)
        })
    }
}

// ---------------------------------------------------------------------------------------------
// The two actions

fn issues_error(issues: &[tia_hw::HwIssue]) -> ToolError {
    let shown: Vec<String> = issues
        .iter()
        .take(10)
        .map(|i| format!("{} at {}: {}", i.code, i.path, i.message))
        .collect();
    let more = issues.len().saturating_sub(shown.len());
    let mut msg = format!(
        "the hardware spec is invalid ({} issue(s)): {}",
        issues.len(),
        shown.join("; ")
    );
    if more > 0 {
        msg.push_str(&format!("; and {more} more"));
    }
    ToolError::validation(msg).with_hint(
        "type identifiers come from tia_hw(action=catalog_search); subnets and IO systems must be declared",
    )
}

fn mismatch_text(m: &[Mismatch]) -> String {
    m.iter()
        .take(10)
        .map(|x| {
            format!(
                "{} {} (expected {}, actual {})",
                x.code, x.path, x.expected, x.actual
            )
        })
        .collect::<Vec<_>>()
        .join("; ")
}

fn compile_diagnostics(results: &[(String, CompileResult)]) -> Vec<Diagnostic> {
    results
        .iter()
        .flat_map(|(_, r)| {
            r.messages.iter().map(|m| Diagnostic {
                severity: m.severity,
                path: Some(m.path.clone()),
                line: m.line,
                code: None,
                message: m.description.clone(),
            })
        })
        .collect()
}

impl Core {
    /// `tia_hw(action=plan)`: read, validate, plan, store.
    pub(crate) async fn hw_plan(&self, w: &dyn WorkerConnection, spec: HwPlanSpec) -> ToolResult {
        let issues = tia_hw::validate(&spec);
        if !issues.is_empty() {
            return Err(issues_error(&issues));
        }
        let read = read_state(w, &spec).await?;
        let plan = tia_hw::plan(&read.state, &read.spec, &read.hash).map_err(|i| issues_error(&i))?;
        let confirm = needs_confirm(&plan);
        let changes: Vec<Value> = plan
            .changes
            .iter()
            .map(|c| {
                let mut v = serde_json::to_value(c).unwrap_or(Value::Null);
                if let Value::Object(m) = &mut v {
                    m.insert("class".into(), json!(change_class(&c.op)));
                }
                v
            })
            .collect();
        let data = json!({
            "plan_id": plan.plan_id,
            "project_hash": plan.project_hash,
            "changes": changes,
            "risks": plan.risks,
            "requires_confirm": confirm,
            "empty": plan.is_empty(),
        });
        let mut out = ToolOutput::new(data);
        for n in read.notes.iter().take(20) {
            out = out.warn("HW_NOT_MAPPED", n.clone());
        }
        out = if plan.is_empty() {
            out.hint("the project already matches the spec: nothing to apply")
        } else if confirm {
            out.hint(format!(
                "review changes and risks, then tia_hw(action=apply, plan_id=\"{}\", confirm=true)",
                plan.plan_id
            ))
        } else {
            out.hint(format!("tia_hw(action=apply, plan_id=\"{}\")", plan.plan_id))
        };
        let mut store = self
            .hw_plans
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        store.insert(StoredPlan {
            plan,
            spec,
            worker_hash: read.worker_hash,
        });
        Ok(out)
    }

    /// `tia_hw(action=apply)`: runs before dispatch (own working-copy / snapshot steps).
    pub(crate) async fn hw_apply(
        &self,
        w: &dyn WorkerConnection,
        plan_id: &str,
        confirm: bool,
    ) -> ToolResult {
        let stored = {
            let store = self
                .hw_plans
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            store.get(plan_id)
        };
        let Some(StoredPlan {
            plan,
            spec,
            worker_hash,
        }) = stored
        else {
            return Err(ToolError::new(
                ErrorCode::NotFound,
                format!("plan `{plan_id}` is not known in this session"),
            )
            .with_hint(format!(
                "compute it with tia_hw(action=plan); the last {MAX_PLANS} plans of the session are kept"
            )));
        };
        if needs_confirm(&plan) && !confirm {
            return Err(ToolError::new(
                ErrorCode::ConfirmationRequired,
                format!(
                    "plan `{plan_id}` deletes objects or carries {} risk(s): it needs confirm:true",
                    plan.risks.len()
                ),
            )
            .with_hint("review changes / risks of the plan, then repeat with confirm:true"));
        }
        let mut st = self.work.lock().await;
        let (key, created) = self.ensure_working_copy(w, &mut st).await?;
        let read = read_state(w, &spec).await?;
        // A working copy made by this very call is a file copy of the saved, unmodified original the plan was
        // read from; its worker hash may differ (project path), so only the hardware state is compared then.
        let fresh_copy = created
            .as_ref()
            .is_some_and(|i| i.get("reused") == Some(&json!(false)));
        let current = if fresh_copy {
            plan_hash(&worker_hash, &read.state)
        } else {
            read.hash.clone()
        };
        if let Err(stale) = tia_hw::check_fresh(&plan, &current) {
            return Err(ToolError::new(ErrorCode::PlanStale, stale.to_string()).with_hint(
                "the project changed after the plan was computed: run tia_hw(action=plan) with the same spec again \
                 and apply the new plan_id",
            ));
        }
        let mut data = json!({ "plan_id": plan_id });
        if let Some(info) = created {
            data["working_copy"] = info;
        }
        if plan.is_empty() {
            return Ok(ToolOutput::new(data).hint("the plan has no changes: nothing was done"));
        }
        let snapshot_id = if self.is_direct() {
            // ADR-0020: a backup only for large plans (or backup:"always"/"save").
            let Some(_) = key else {
                return Err(ToolError::new(ErrorCode::NoProjectOpen, "no project is open")
                    .with_hint("call tia_session(action=open_project) first"));
            };
            let size = crate::direct::OpSize::Changes(plan.changes.len());
            self.backup_if_needed(w, &mut st, size, &format!("tia_hw.apply {plan_id}"))
                .await?
        } else {
            let supported = w
                .hello()
                .and_then(|h| h.capabilities.get("snapshot"))
                .is_none_or(|c| c.status != CapabilityStatus::Unsupported);
            let Some(k) = key.as_deref().filter(|_| supported) else {
                return Err(ToolError::new(
                    ErrorCode::UnsupportedOnVersion,
                    "apply needs a snapshot first (rollback), and none can be taken here",
                )
                .with_hint(
                    "open a project; see tia_server(action=get_capabilities), capability `snapshot`",
                ));
            };
            Some(
                self.auto_snapshot(w, &mut st, k, format!("tia_hw.apply {plan_id}"))
                    .await
                    .map_err(|mut e| {
                        e.message = format!(
                            "snapshot before the apply failed (nothing was changed): {}",
                            e.message
                        );
                        e
                    })?,
            )
        };
        if self.is_direct()
            && let Some(id) = &snapshot_id
        {
            data["backup_id"] = json!(id);
        }
        let mut exec = WorkerExecutor {
            w,
            index: read.index,
            snapshot_id: snapshot_id.clone(),
        };
        let report: ApplyReport = tia_hw::apply_async(&plan, &mut exec).await;
        Self::count_write(&mut st, key.as_deref());
        let fail = |code: ErrorCode, msg: String, rollback: &str| {
            let mut e = ToolError::new(code, format!("{msg}; {rollback}")).with_hint(
                "unless the message says ROLLBACK FAILED the project is back at its state before the apply; fix the spec (or the project) and plan again",
            );
            e.snapshot_id = snapshot_id.clone();
            e
        };
        if let Some(f) = &report.failed {
            let rb = match &report.rollback {
                tia_hw::RollbackOutcome::Failed { .. } if snapshot_id.is_none() => NO_BACKUP_TEXT.to_owned(),
                tia_hw::RollbackOutcome::Failed { error } => {
                    format!(
                        "ROLLBACK FAILED ({error}): restore snapshot {} with tia_session(action=rollback)",
                        snapshot_id.as_deref().unwrap_or_default()
                    )
                }
                _ => format!(
                    "rolled back to snapshot {}",
                    snapshot_id.as_deref().unwrap_or_default()
                ),
            };
            let code = f.error.code.parse().unwrap_or(ErrorCode::OpennessException);
            return Err(fail(
                code,
                format!(
                    "apply of {plan_id} failed at change {}: {}; {} change(s) were done, {} not run",
                    f.id,
                    f.error.message,
                    report.done.len(),
                    report.not_run.len()
                ),
                &rb,
            ));
        }
        // Hardware compile of every spec device (a device compiles its whole station).
        let mut compiled = Vec::new();
        for d in spec
            .devices
            .iter()
            .map(|d| d.name.clone())
            .collect::<BTreeSet<_>>()
        {
            let p = path(&[DEVICES, &d])?;
            match rpc_call::<rpc::HwCompile>(
                w,
                &CompileParams {
                    path: p,
                    dry_run: false,
                    max_messages: None,
                    severity: None,
                },
            )
            .await
            {
                Ok(r) => compiled.push((d, r)),
                Err(e) => {
                    let rb = self.restore(w, snapshot_id.as_deref()).await;
                    return Err(fail(
                        e.code,
                        format!("hardware compile of `{d}` failed: {}", e.message),
                        &rb,
                    ));
                }
            }
        }
        let errors: u32 = compiled.iter().map(|(_, r)| r.errors).sum();
        if errors > 0 {
            let rb = self.restore(w, snapshot_id.as_deref()).await;
            let first = compiled
                .iter()
                .flat_map(|(_, r)| r.messages.iter())
                .find(|m| m.severity == tia_protocol::Severity::Error)
                .map(|m| format!(": {} ({})", m.description, m.path))
                .unwrap_or_default();
            return Err(fail(
                ErrorCode::CompileFailed,
                format!("hardware compile after the apply reported {errors} error(s){first}"),
                &rb,
            ));
        }
        // Oracle on the re-read project.
        let after = match read_state(w, &spec).await {
            Ok(r) => r,
            Err(e) => {
                let rb = self.restore(w, snapshot_id.as_deref()).await;
                return Err(fail(
                    e.code,
                    format!("re-reading the hardware failed: {}", e.message),
                    &rb,
                ));
            }
        };
        let mismatches = tia_hw::oracle(&after.spec, &after.state);
        if !mismatches.is_empty() {
            let rb = self.restore(w, snapshot_id.as_deref()).await;
            return Err(fail(
                ErrorCode::ValidationFailed,
                format!(
                    "hardware oracle: the re-read project differs from the spec in {} place(s): {}",
                    mismatches.len(),
                    mismatch_text(&mismatches)
                ),
                &rb,
            ));
        }
        {
            let mut store = self
                .hw_plans
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            store.remove(plan_id);
        }
        data["applied"] = json!(true);
        data["report"] = serde_json::to_value(&report).unwrap_or(Value::Null);
        data["oracle"] = json!({ "ok": true, "mismatches": [] });
        data["compile"] = compiled
            .iter()
            .map(
                |(d, r)| json!({ "device": d, "state": r.state, "errors": r.errors, "warnings": r.warnings, "listing": r.listing }),
            )
            .collect();
        data["project_hash"] = json!(after.hash);
        data["snapshot_id"] = json!(snapshot_id);
        let mut out = ToolOutput::new(data);
        out.diagnostics = compile_diagnostics(&compiled);
        out.snapshot_id = snapshot_id.clone();
        Ok(match &snapshot_id {
            Some(id) if self.is_direct() => out.hint(format!(
                "applied on the open project (not saved); backup {id} was taken before: \
                 tia_session(action=restore_backup, backup_id=\"{id}\", confirm=true) restores it; Edit > Undo in TIA \
                 Portal reverts the changes one by one"
            )),
            Some(id) => out.hint(format!(
                "applied on the working copy; tia_session(action=rollback, snapshot_id=\"{id}\", confirm=true) \
                 undoes it, promote keeps it"
            )),
            None => out.hint(crate::direct::UNSAVED_HINT),
        })
    }

    /// Restore the pre-apply snapshot; returns the text for the error message.
    pub(crate) async fn restore(&self, w: &dyn WorkerConnection, snapshot_id: Option<&str>) -> String {
        let Some(snapshot_id) = snapshot_id else {
            return NO_BACKUP_TEXT.to_owned();
        };
        match rpc_call::<rpc::SnapshotRestore>(
            w,
            &SnapshotRestoreParams {
                snapshot_id: snapshot_id.to_owned(),
                dry_run: false,
            },
        )
        .await
        {
            Ok(_) => format!("rolled back to snapshot {snapshot_id}"),
            Err(e) => format!(
                "ROLLBACK FAILED ({}): restore snapshot {snapshot_id} with tia_session(action=rollback)",
                e.message
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tia_protocol::HwItemInfo;

    fn p(s: &str) -> ObjectPath {
        s.parse().unwrap()
    }

    fn item(path: &str, pos: Option<i32>, ty: Option<&str>, class: Option<&str>, ni: bool) -> HwItemInfo {
        HwItemInfo {
            path: p(path),
            name: p(path).name().to_owned(),
            position: pos,
            type_identifier: ty.map(Into::into),
            order_number: None,
            firmware_version: None,
            classification: class.map(Into::into),
            built_in: false,
            network_interface: ni,
        }
    }

    #[test]
    fn openness_names_are_pascal_case() {
        assert_eq!(openness_name("pn_device_number"), "PnDeviceNumber");
        assert_eq!(openness_name("ip_protocol_selection"), "IpProtocolSelection");
        assert_eq!(openness_name("comment"), "Comment");
    }

    #[test]
    fn et200sp_station_maps_to_head_type_modules_and_x1() {
        let info = HwDeviceInfo {
            path: p("Devices/ET_1"),
            name: "ET_1".into(),
            type_identifier: Some("System:Device.ET200SP".into()),
            order_number: None,
            items: vec![
                item(
                    "Devices/ET_1/BA 2xRJ45",
                    Some(127),
                    Some("OrderNumber:BA"),
                    None,
                    false,
                ),
                item("Devices/ET_1/DI_1", Some(1), Some("OrderNumber:DI"), None, false),
                item(
                    "Devices/ET_1/IM_1",
                    Some(0),
                    Some("OrderNumber:IM/V4.2"),
                    Some("HM"),
                    false,
                ),
                item("Devices/ET_1/IM_1/PROFINET interface", Some(1), None, None, true),
                item(
                    "Devices/ET_1/Rack_0",
                    Some(0),
                    Some("System:Rack.ET200SP"),
                    None,
                    false,
                ),
            ],
        };
        let (d, idx) = map_device(&info, &mut Vec::new());
        assert_eq!(d.type_identifier, "OrderNumber:IM/V4.2");
        assert_eq!(idx.racks[&0], p("Devices/ET_1/Rack_0"));
        let slots: Vec<(u32, bool)> = d.items.iter().map(|i| (i.slot, i.built_in)).collect();
        assert_eq!(slots, [(127, false), (1, false), (0, true)]);
        assert_eq!(idx.ifaces["X1"], p("Devices/ET_1/IM_1/PROFINET interface"));
        assert_eq!(d.interfaces[0].name, "X1");
    }

    #[test]
    fn plan_store_is_bounded_and_deduplicated() {
        let mut s = PlanStore::default();
        for i in 0..(MAX_PLANS + 3) {
            s.insert(StoredPlan {
                plan: HwPlan {
                    plan_id: format!("hwp-{i}"),
                    project_hash: String::new(),
                    changes: vec![],
                    risks: vec![],
                },
                spec: HwPlanSpec::default(),
                worker_hash: String::new(),
            });
        }
        assert_eq!(s.len(), MAX_PLANS);
        assert!(s.get("hwp-0").is_none());
        assert!(s.get(&format!("hwp-{}", MAX_PLANS + 2)).is_some());
        s.remove("hwp-5");
        assert!(s.get("hwp-5").is_none());
    }

    #[test]
    fn deletes_and_risks_need_confirm() {
        let mut plan = HwPlan {
            plan_id: "x".into(),
            project_hash: String::new(),
            changes: vec![],
            risks: vec![],
        };
        assert!(!needs_confirm(&plan));
        plan.changes.push(tia_hw::HwChange {
            id: "c001-delete_subnet".into(),
            op: HwOp::DeleteSubnet { subnet: "PN".into() },
            before: Value::Null,
            after: Value::Null,
        });
        assert!(needs_confirm(&plan));
        assert_eq!(subnet_kind(Some("Ethernet"), None), Some(SubnetKind::Profinet));
        assert_eq!(
            subnet_kind(None, Some("System:Subnet.Profibus")),
            Some(SubnetKind::Profibus)
        );
        assert_eq!(
            rack_number("Rail_0", Some("OrderNumber:6ES7 590-1***0-0AA0")),
            Some(0)
        );
        assert_eq!(rack_number("DI_1", Some("OrderNumber:x")), None);
    }
}
