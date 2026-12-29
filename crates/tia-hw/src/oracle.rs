//! Hardware oracle (SPEC §7.3): after `apply`, the re-read project must match the spec.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::model::{Attributes, HwState, InterfaceRef};
use crate::spec::HwPlanSpec;

/// Stable mismatch codes.
pub mod mismatch {
    pub const MISSING_DEVICE: &str = "HW_MISSING_DEVICE";
    pub const DEVICE_TYPE: &str = "HW_DEVICE_TYPE_MISMATCH";
    pub const MISSING_MODULE: &str = "HW_MISSING_MODULE";
    pub const MODULE_TYPE: &str = "HW_MODULE_TYPE_MISMATCH";
    pub const MODULE_NAME: &str = "HW_MODULE_NAME_MISMATCH";
    pub const ATTRIBUTE: &str = "HW_ATTRIBUTE_MISMATCH";
    pub const MISSING_SUBNET: &str = "HW_MISSING_SUBNET";
    pub const SUBNET_TYPE: &str = "HW_SUBNET_TYPE_MISMATCH";
    pub const CONNECTION: &str = "HW_CONNECTION_MISMATCH";
    pub const MISSING_IO_SYSTEM: &str = "HW_MISSING_IO_SYSTEM";
    pub const IO_SYSTEM: &str = "HW_IO_SYSTEM_MISMATCH";
    pub const MEMBERSHIP: &str = "HW_IO_MEMBERSHIP_MISMATCH";
    pub const UNEXPECTED: &str = "HW_UNEXPECTED_OBJECT";
}

/// A difference between spec and re-read project. `path` is name-based: `/devices/PLC_1/interfaces/X1/ip_address`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Mismatch {
    pub code: String,
    pub path: String,
    pub expected: Value,
    pub actual: Value,
}

fn mm(out: &mut Vec<Mismatch>, code: &str, path: String, expected: Value, actual: Value) {
    out.push(Mismatch {
        code: code.into(),
        path,
        expected,
        actual,
    });
}

fn check_attrs(out: &mut Vec<Mismatch>, path: &str, want: &Attributes, have: &Attributes) {
    for (k, v) in want {
        let got = have.get(k).cloned().unwrap_or(Value::Null);
        if &got != v {
            mm(out, mismatch::ATTRIBUTE, format!("{path}/{k}"), v.clone(), got);
        }
    }
}

/// Compare the spec against a re-read state. Empty = the project matches. With `prune`, objects the spec does not
/// mention (except built-in items) are reported as unexpected.
pub fn oracle(desired: &HwPlanSpec, reread: &HwState) -> Vec<Mismatch> {
    let n = desired.normalize();
    let mut out = Vec::new();
    for (name, nd) in &n.devices {
        let p = format!("/devices/{name}");
        let Some(d) = reread.device(name) else {
            mm(
                &mut out,
                mismatch::MISSING_DEVICE,
                p,
                json!(nd.type_identifier),
                Value::Null,
            );
            continue;
        };
        if d.type_identifier != nd.type_identifier {
            mm(
                &mut out,
                mismatch::DEVICE_TYPE,
                format!("{p}/type"),
                json!(nd.type_identifier),
                json!(d.type_identifier),
            );
        }
        check_attrs(
            &mut out,
            &format!("{p}/attributes"),
            &nd.attributes,
            &d.attributes,
        );
        for (&(rack, slot), m) in &nd.modules {
            let mp = format!("{p}/modules/{rack}/{slot}");
            let Some(it) = d.items.iter().find(|i| i.rack == rack && i.slot == slot) else {
                mm(
                    &mut out,
                    mismatch::MISSING_MODULE,
                    mp,
                    json!(m.type_identifier),
                    Value::Null,
                );
                continue;
            };
            if it.type_identifier.as_deref() != Some(m.type_identifier.as_str()) {
                mm(
                    &mut out,
                    mismatch::MODULE_TYPE,
                    format!("{mp}/type"),
                    json!(m.type_identifier),
                    json!(it.type_identifier),
                );
            }
            if let Some(nm) = &m.name
                && nm != &it.name
            {
                mm(
                    &mut out,
                    mismatch::MODULE_NAME,
                    format!("{mp}/name"),
                    json!(nm),
                    json!(it.name),
                );
            }
            check_attrs(
                &mut out,
                &format!("{mp}/attributes"),
                &m.attributes,
                &it.attributes,
            );
        }
        if n.prune {
            for it in d
                .items
                .iter()
                .filter(|i| !i.built_in && !nd.modules.contains_key(&(i.rack, i.slot)))
            {
                mm(
                    &mut out,
                    mismatch::UNEXPECTED,
                    format!("{p}/modules/{}/{}", it.rack, it.slot),
                    Value::Null,
                    json!(it.name),
                );
            }
        }
        for (iname, ni) in &nd.interfaces {
            let ip = format!("{p}/interfaces/{iname}");
            let empty = Attributes::new();
            let have = d
                .interfaces
                .iter()
                .find(|i| &i.name == iname)
                .map_or(&empty, |i| &i.attributes);
            check_attrs(&mut out, &ip, &ni.attributes, have);
            let r = InterfaceRef::new(name, iname);
            if let Some(s) = &ni.subnet {
                let got = reread.subnet_of(&r);
                if got != Some(s.as_str()) {
                    mm(
                        &mut out,
                        mismatch::CONNECTION,
                        format!("{ip}/subnet"),
                        json!(s),
                        json!(got),
                    );
                }
            }
            if let Some(x) = &ni.io_member {
                let got = reread.io_system_of_member(&r);
                if got != Some(x.as_str()) {
                    mm(
                        &mut out,
                        mismatch::MEMBERSHIP,
                        format!("{ip}/io_system"),
                        json!(x),
                        json!(got),
                    );
                }
            }
        }
    }
    for (s, kind) in &n.subnets {
        match reread.subnet(s) {
            None => mm(
                &mut out,
                mismatch::MISSING_SUBNET,
                format!("/subnets/{s}"),
                json!(kind),
                Value::Null,
            ),
            Some(have) if have.kind != *kind => mm(
                &mut out,
                mismatch::SUBNET_TYPE,
                format!("/subnets/{s}/type"),
                json!(kind),
                json!(have.kind),
            ),
            Some(_) => {}
        }
    }
    for (x, nio) in &n.io_systems {
        let p = format!("/io_systems/{x}");
        let Some(io) = reread.io_system(x) else {
            mm(
                &mut out,
                mismatch::MISSING_IO_SYSTEM,
                p,
                json!(nio.controller),
                Value::Null,
            );
            continue;
        };
        if io.controller != nio.controller {
            mm(
                &mut out,
                mismatch::IO_SYSTEM,
                format!("{p}/controller"),
                json!(nio.controller),
                json!(io.controller),
            );
        }
        if nio.subnet.as_deref() != Some(io.subnet.as_str()) {
            mm(
                &mut out,
                mismatch::IO_SYSTEM,
                format!("{p}/subnet"),
                json!(nio.subnet),
                json!(io.subnet),
            );
        }
    }
    if n.prune {
        for d in reread.devices.iter().filter(|d| !n.devices.contains_key(&d.name)) {
            mm(
                &mut out,
                mismatch::UNEXPECTED,
                format!("/devices/{}", d.name),
                Value::Null,
                json!(d.type_identifier),
            );
        }
        for s in reread.subnets.iter().filter(|s| !n.subnets.contains_key(&s.name)) {
            mm(
                &mut out,
                mismatch::UNEXPECTED,
                format!("/subnets/{}", s.name),
                Value::Null,
                json!(s.kind),
            );
        }
        for io in reread
            .io_systems
            .iter()
            .filter(|io| !n.io_systems.contains_key(&io.name))
        {
            mm(
                &mut out,
                mismatch::UNEXPECTED,
                format!("/io_systems/{}", io.name),
                Value::Null,
                json!(io.controller),
            );
        }
    }
    out
}
