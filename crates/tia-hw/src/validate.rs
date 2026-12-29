//! Offline validation of an [`HwPlanSpec`] (no TIA): names, addresses, PROFINET names, slots, references and
//! type-identifier syntax. Every issue has a stable code and a JSON path into the spec.

use std::collections::{BTreeMap, BTreeSet};
use std::net::Ipv4Addr;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::model::{Attributes, InterfaceRef, SubnetKind, attr};
use crate::spec::HwPlanSpec;

/// Stable issue codes.
pub mod codes {
    pub const EMPTY_NAME: &str = "HW_EMPTY_NAME";
    pub const DUPLICATE_NAME: &str = "HW_DUPLICATE_NAME";
    pub const INVALID_TYPE_IDENTIFIER: &str = "HW_INVALID_TYPE_IDENTIFIER";
    pub const SLOT_COLLISION: &str = "HW_SLOT_COLLISION";
    pub const INVALID_IP: &str = "HW_INVALID_IP";
    pub const INVALID_PREFIX: &str = "HW_INVALID_PREFIX";
    pub const IP_NOT_HOST: &str = "HW_IP_NOT_HOST";
    pub const DUPLICATE_IP: &str = "HW_DUPLICATE_IP";
    pub const IP_SUBNET_MISMATCH: &str = "HW_IP_SUBNET_MISMATCH";
    pub const INVALID_PN_NAME: &str = "HW_INVALID_PN_NAME";
    pub const DUPLICATE_PN_NAME: &str = "HW_DUPLICATE_PN_NAME";
    pub const UNKNOWN_DEVICE: &str = "HW_UNKNOWN_DEVICE";
    pub const UNKNOWN_SUBNET: &str = "HW_UNKNOWN_SUBNET";
    pub const UNKNOWN_IO_SYSTEM: &str = "HW_UNKNOWN_IO_SYSTEM";
    pub const IO_SYSTEM_WITHOUT_SUBNET: &str = "HW_IO_SYSTEM_WITHOUT_SUBNET";
    pub const IO_SYSTEM_SUBNET_CONFLICT: &str = "HW_IO_SYSTEM_SUBNET_CONFLICT";
    pub const IO_SYSTEM_SUBNET_KIND: &str = "HW_IO_SYSTEM_SUBNET_KIND";
    pub const DUPLICATE_CONTROLLER: &str = "HW_DUPLICATE_CONTROLLER";
    pub const INVALID_ATTRIBUTE: &str = "HW_INVALID_ATTRIBUTE";
    pub const ATTRIBUTE_CONFLICT: &str = "HW_ATTRIBUTE_CONFLICT";
    /// Plan-time: a spec module targets a slot held by a built-in item of another type.
    pub const SLOT_OCCUPIED_BY_BUILT_IN: &str = "HW_SLOT_OCCUPIED_BY_BUILT_IN";
    /// Plan-time: internal inconsistency while simulating the plan (a bug).
    pub const PLAN_INTERNAL: &str = "HW_PLAN_INTERNAL";
}

/// A validation / planning issue. Maps to the MCP error `VALIDATION_FAILED` with these as details.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HwIssue {
    pub code: String,
    /// JSON path into the spec, e.g. `$.devices[1].interfaces[0].ip`.
    pub path: String,
    pub message: String,
}

impl HwIssue {
    pub fn new(code: &str, path: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            path: path.into(),
            message: message.into(),
        }
    }
}

/// Parsed `a.b.c.d[/prefix]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParsedIp {
    pub addr: Ipv4Addr,
    pub prefix: Option<u8>,
}

impl ParsedIp {
    pub fn mask(&self) -> Option<Ipv4Addr> {
        self.prefix.map(prefix_to_mask)
    }
    pub fn network(&self) -> Option<Ipv4Addr> {
        self.mask()
            .map(|m| Ipv4Addr::from(u32::from(self.addr) & u32::from(m)))
    }
}

pub fn prefix_to_mask(prefix: u8) -> Ipv4Addr {
    let p = u32::from(prefix.min(32));
    Ipv4Addr::from(if p == 0 { 0 } else { u32::MAX << (32 - p) })
}

/// Parse and check an interface address. Returns `(code, message)` on error.
///
/// Rules: canonical dotted quad (no leading zeros); not 0.x, loopback, multicast/reserved (≥ 224), broadcast;
/// prefix 1..=30; the host part must be neither all zeros (network) nor all ones (broadcast).
pub fn parse_ip(s: &str) -> Result<ParsedIp, (&'static str, String)> {
    let (a, p) = match s.split_once('/') {
        Some((a, p)) => (a, Some(p)),
        None => (s, None),
    };
    let addr: Ipv4Addr = a
        .parse()
        .map_err(|_| (codes::INVALID_IP, format!("`{s}` is not an IPv4 address")))?;
    let o = addr.octets();
    if o[0] == 0 || o[0] == 127 || o[0] >= 224 {
        return Err((
            codes::INVALID_IP,
            format!("`{a}` is not a usable unicast address"),
        ));
    }
    let prefix = match p {
        None => None,
        Some(p) => {
            let n: u8 = p
                .parse()
                .ok()
                .filter(|n| (1..=30).contains(n) && !p.starts_with('0'))
                .ok_or((codes::INVALID_PREFIX, format!("prefix `/{p}` must be 1..=30")))?;
            Some(n)
        }
    };
    let ip = ParsedIp { addr, prefix };
    if let Some(m) = ip.mask() {
        let host = u32::from(addr) & !u32::from(m);
        if host == 0 || host == !u32::from(m) {
            return Err((
                codes::IP_NOT_HOST,
                format!("`{s}` is the network or broadcast address of its subnet"),
            ));
        }
    }
    Ok(ip)
}

/// PROFINET device name (NameOfStation) rule implemented, after IEC 61158-6-10 (DNS-compatible, RFC 1035 style):
/// - total length 1..=240; one or more labels separated by `.`, each label 1..=63 characters;
/// - characters `a-z`, `0-9`, `-` only (lower case: TIA converts upper case, so we require the converted form);
/// - a label neither starts nor ends with `-`;
/// - the first label is not of the form `port-xyz` or `port-xyz-abcde` (x..e digits);
/// - the name is not of the form `n.n.n.n` (n = 0..999), i.e. it must not look like an IP address;
/// - it does not start with `xn--` (punycode is not allowed).
pub fn validate_pn_name(s: &str) -> Result<(), String> {
    if s.is_empty() || s.len() > 240 {
        return Err(format!("PROFINET name `{s}` must be 1..=240 characters"));
    }
    if s.starts_with("xn--") {
        return Err(format!("PROFINET name `{s}` must not start with `xn--`"));
    }
    let labels: Vec<&str> = s.split('.').collect();
    for l in &labels {
        if l.is_empty() || l.len() > 63 {
            return Err(format!(
                "PROFINET name `{s}`: each label must be 1..=63 characters"
            ));
        }
        if !l
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            return Err(format!(
                "PROFINET name `{s}`: only a-z, 0-9, `-` and `.` are allowed (lower case)"
            ));
        }
        if l.starts_with('-') || l.ends_with('-') {
            return Err(format!(
                "PROFINET name `{s}`: a label must not start or end with `-`"
            ));
        }
    }
    let digits = |t: &str, n: usize| t.len() == n && t.bytes().all(|b| b.is_ascii_digit());
    if let Some(rest) = labels[0].strip_prefix("port-") {
        let parts: Vec<&str> = rest.split('-').collect();
        let reserved = match parts.as_slice() {
            [a] => digits(a, 3),
            [a, b] => digits(a, 3) && digits(b, 5),
            _ => false,
        };
        if reserved {
            return Err(format!("PROFINET name `{s}`: `port-xyz[-abcde]` is reserved"));
        }
    }
    if labels.len() == 4
        && labels
            .iter()
            .all(|l| !l.is_empty() && l.len() <= 3 && l.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err(format!(
            "PROFINET name `{s}` must not have the form of an IP address"
        ));
    }
    Ok(())
}

/// Form of a catalog type identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TypeIdKind {
    OrderNumber,
    Gsd,
    System,
}

/// Syntax check only; values must come from `catalog_search`.
/// - `OrderNumber:<article number>[/V<n>(.<n>)*]` — article number of letters, digits, space, `-`, `.`, `_`;
/// - `GSD:<file>/<segment>[/<segment>…]` — at least two non-empty `/`-separated segments;
/// - `System:<name>` — non-empty, no whitespace.
pub fn validate_type_identifier(s: &str) -> Result<TypeIdKind, String> {
    let bad = |why: &str| Err(format!("type identifier `{s}`: {why}"));
    if let Some(rest) = s.strip_prefix("OrderNumber:") {
        let (mlfb, ver) = match rest.rsplit_once('/') {
            Some((m, v)) => (m, Some(v)),
            None => (rest, None),
        };
        let mlfb_ok = !mlfb.trim().is_empty()
            && mlfb == mlfb.trim()
            && mlfb
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b' ' | b'-' | b'.' | b'_'));
        if !mlfb_ok {
            return bad("expected `OrderNumber:<article number>/V<x.y>`");
        }
        if let Some(v) = ver {
            let ok = v.strip_prefix('V').is_some_and(|n| {
                !n.is_empty()
                    && n.split('.')
                        .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
            });
            if !ok {
                return bad("version must look like `V2.9`");
            }
        }
        return Ok(TypeIdKind::OrderNumber);
    }
    if let Some(rest) = s.strip_prefix("GSD:") {
        let segs: Vec<&str> = rest.split('/').collect();
        if segs.len() < 2 || segs.iter().any(|p| p.trim().is_empty()) {
            return bad("expected `GSD:<gsd file>/<kind>/<id>`");
        }
        return Ok(TypeIdKind::Gsd);
    }
    if let Some(rest) = s.strip_prefix("System:") {
        if rest.is_empty() || rest.chars().any(char::is_whitespace) {
            return bad("expected `System:<name>` without whitespace");
        }
        return Ok(TypeIdKind::System);
    }
    bad("must start with `OrderNumber:`, `GSD:` or `System:`")
}

fn check_attributes(attrs: &Attributes, reserved: &[&str], path: &str, out: &mut Vec<HwIssue>) {
    for (k, v) in attrs {
        let p = format!("{path}.attributes.{k}");
        let key_ok = !k.is_empty()
            && k.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
            && !k.starts_with(|c: char| c.is_ascii_digit());
        if !key_ok {
            out.push(HwIssue::new(
                codes::INVALID_ATTRIBUTE,
                p,
                format!("attribute key `{k}` must be snake_case"),
            ));
        } else if v == &Value::Null {
            out.push(HwIssue::new(
                codes::INVALID_ATTRIBUTE,
                p,
                format!("attribute `{k}` must not be null"),
            ));
        } else if reserved.contains(&k.as_str()) {
            out.push(HwIssue::new(
                codes::ATTRIBUTE_CONFLICT,
                p,
                format!("attribute `{k}` is set through its dedicated field"),
            ));
        }
    }
}

fn check_name(name: &str, path: String, seen: &mut BTreeSet<String>, what: &str, out: &mut Vec<HwIssue>) {
    if name.trim().is_empty() {
        out.push(HwIssue::new(
            codes::EMPTY_NAME,
            path,
            format!("{what} name must not be empty"),
        ));
    } else if !seen.insert(name.to_string()) {
        out.push(HwIssue::new(
            codes::DUPLICATE_NAME,
            path,
            format!("duplicate {what} name `{name}`"),
        ));
    }
}

/// Validate a spec. Empty result = valid.
pub fn validate(spec: &HwPlanSpec) -> Vec<HwIssue> {
    let mut out = Vec::new();
    let subnets: BTreeMap<&str, SubnetKind> =
        spec.subnets.iter().map(|s| (s.name.as_str(), s.kind)).collect();
    let io_names: BTreeSet<&str> = spec.io_systems.iter().map(|s| s.name.as_str()).collect();

    let mut seen = BTreeSet::new();
    for (i, s) in spec.subnets.iter().enumerate() {
        check_name(
            &s.name,
            format!("$.subnets[{i}].name"),
            &mut seen,
            "subnet",
            &mut out,
        );
    }

    let mut dev_seen = BTreeSet::new();
    for (di, d) in spec.devices.iter().enumerate() {
        let dp = format!("$.devices[{di}]");
        check_name(&d.name, format!("{dp}.name"), &mut dev_seen, "device", &mut out);
        if let Err(m) = validate_type_identifier(&d.type_identifier) {
            out.push(HwIssue::new(
                codes::INVALID_TYPE_IDENTIFIER,
                format!("{dp}.type"),
                m,
            ));
        }
        check_attributes(&d.attributes, &[], &dp, &mut out);
        let mut slots = BTreeSet::new();
        let mut mod_names = BTreeSet::new();
        for (mi, m) in d.modules.iter().enumerate() {
            let mp = format!("{dp}.modules[{mi}]");
            if !slots.insert((m.rack, m.slot)) {
                out.push(HwIssue::new(
                    codes::SLOT_COLLISION,
                    format!("{mp}.slot"),
                    format!(
                        "device `{}`: rack {} slot {} is used twice",
                        d.name, m.rack, m.slot
                    ),
                ));
            }
            if let Err(e) = validate_type_identifier(&m.type_identifier) {
                out.push(HwIssue::new(
                    codes::INVALID_TYPE_IDENTIFIER,
                    format!("{mp}.type"),
                    e,
                ));
            }
            if let Some(n) = &m.name {
                check_name(n, format!("{mp}.name"), &mut mod_names, "module", &mut out);
            }
            check_attributes(&m.attributes, &[attr::NAME], &mp, &mut out);
        }
        let mut if_names = BTreeSet::new();
        for (ii, itf) in d.interfaces.iter().enumerate() {
            let ip = format!("{dp}.interfaces[{ii}]");
            check_name(
                &itf.name,
                format!("{ip}.name"),
                &mut if_names,
                "interface",
                &mut out,
            );
            if let Some(a) = &itf.ip
                && let Err((code, m)) = parse_ip(a)
            {
                out.push(HwIssue::new(code, format!("{ip}.ip"), m));
            }
            if let Some(pn) = &itf.pn_name
                && let Err(m) = validate_pn_name(pn)
            {
                out.push(HwIssue::new(codes::INVALID_PN_NAME, format!("{ip}.pn_name"), m));
            }
            if let Some(s) = &itf.subnet
                && !subnets.contains_key(s.as_str())
            {
                out.push(HwIssue::new(
                    codes::UNKNOWN_SUBNET,
                    format!("{ip}.subnet"),
                    format!("unknown subnet `{s}`"),
                ));
            }
            if let Some(x) = &itf.io_system
                && !io_names.contains(x.as_str())
            {
                out.push(HwIssue::new(
                    codes::UNKNOWN_IO_SYSTEM,
                    format!("{ip}.io_system"),
                    format!("unknown IO system `{x}` (declare it under io_systems with its controller)"),
                ));
            }
            check_attributes(
                &itf.attributes,
                &[attr::IP_ADDRESS, attr::SUBNET_MASK, attr::PN_NAME],
                &ip,
                &mut out,
            );
        }
    }

    let mut io_seen = BTreeSet::new();
    let mut controllers: BTreeSet<&InterfaceRef> = BTreeSet::new();
    for (xi, io) in spec.io_systems.iter().enumerate() {
        let xp = format!("$.io_systems[{xi}]");
        check_name(
            &io.name,
            format!("{xp}.name"),
            &mut io_seen,
            "IO system",
            &mut out,
        );
        let ctrl_dev = spec.devices.iter().find(|d| d.name == io.controller.device);
        if ctrl_dev.is_none() {
            out.push(HwIssue::new(
                codes::UNKNOWN_DEVICE,
                format!("{xp}.controller.device"),
                format!("unknown device `{}`", io.controller.device),
            ));
        }
        if !controllers.insert(&io.controller) {
            out.push(HwIssue::new(
                codes::DUPLICATE_CONTROLLER,
                format!("{xp}.controller"),
                format!("interface `{}` already controls another IO system", io.controller),
            ));
        }
        if let Some(s) = &io.subnet {
            match subnets.get(s.as_str()) {
                None => out.push(HwIssue::new(
                    codes::UNKNOWN_SUBNET,
                    format!("{xp}.subnet"),
                    format!("unknown subnet `{s}`"),
                )),
                Some(SubnetKind::Profinet | SubnetKind::Profibus) => {}
                Some(k) => out.push(HwIssue::new(
                    codes::IO_SYSTEM_SUBNET_KIND,
                    format!("{xp}.subnet"),
                    format!("IO system on a {k:?} subnet is not supported (PROFINET or PROFIBUS)"),
                )),
            }
        }
        let ctrl_subnet = ctrl_dev
            .and_then(|d| d.interfaces.iter().find(|i| i.name == io.controller.interface))
            .and_then(|i| i.subnet.as_ref());
        match (&io.subnet, ctrl_subnet) {
            (None, None) => out.push(HwIssue::new(
                codes::IO_SYSTEM_WITHOUT_SUBNET,
                format!("{xp}.subnet"),
                "IO system needs a subnet (on the IO system or on its controller interface)",
            )),
            (Some(a), Some(b)) if a != b => out.push(HwIssue::new(
                codes::IO_SYSTEM_SUBNET_CONFLICT,
                format!("{xp}.subnet"),
                format!("IO system subnet `{a}` differs from its controller interface subnet `{b}`"),
            )),
            _ => {}
        }
    }
    if !out.is_empty() {
        return out; // cross checks below assume resolvable references
    }

    // Cross checks on the normalized form: effective subnet per interface.
    let n = spec.normalize();
    for (di, d) in spec.devices.iter().enumerate() {
        for (ii, itf) in d.interfaces.iter().enumerate() {
            if let (Some(s), Some(x)) = (&itf.subnet, &itf.io_system) {
                let io_sub = n.io_systems.get(x).and_then(|io| io.subnet.as_ref());
                if io_sub.is_some_and(|t| t != s) {
                    out.push(HwIssue::new(
                        codes::IO_SYSTEM_SUBNET_CONFLICT,
                        format!("$.devices[{di}].interfaces[{ii}].subnet"),
                        format!("interface subnet `{s}` differs from the subnet of IO system `{x}`"),
                    ));
                }
            }
        }
    }
    let mut ips: BTreeMap<Ipv4Addr, String> = BTreeMap::new();
    let mut nets: BTreeMap<String, (ParsedIp, String)> = BTreeMap::new();
    let mut pn_names: BTreeMap<(Option<String>, String), String> = BTreeMap::new();
    for (di, d) in spec.devices.iter().enumerate() {
        let nd = &n.devices[&d.name];
        for (ii, itf) in d.interfaces.iter().enumerate() {
            let ip_path = format!("$.devices[{di}].interfaces[{ii}]");
            let eff_subnet = nd.interfaces.get(&itf.name).and_then(|i| i.subnet.clone());
            if let Some(ip) = itf.ip.as_deref().and_then(|s| parse_ip(s).ok()) {
                if let Some(first) = ips.insert(ip.addr, ip_path.clone()) {
                    out.push(HwIssue::new(
                        codes::DUPLICATE_IP,
                        format!("{ip_path}.ip"),
                        format!("IP {} is already used at {first}", ip.addr),
                    ));
                }
                if let (Some(s), Some(_)) = (&eff_subnet, ip.prefix) {
                    match nets.get(s) {
                        None => {
                            nets.insert(s.clone(), (ip, ip_path.clone()));
                        }
                        Some((first, fp)) if first.network() != ip.network() || first.prefix != ip.prefix => {
                            out.push(HwIssue::new(
                                codes::IP_SUBNET_MISMATCH,
                                format!("{ip_path}.ip"),
                                format!(
                                    "`{}` is not in the same IP network as {fp} ({}/{}) on subnet `{s}`",
                                    itf.ip.as_deref().unwrap_or_default(),
                                    first.addr,
                                    first.prefix.unwrap_or_default()
                                ),
                            ));
                        }
                        Some(_) => {}
                    }
                }
            }
            if let Some(pn) = &itf.pn_name
                && let Some(first) = pn_names.insert((eff_subnet.clone(), pn.clone()), ip_path.clone())
            {
                out.push(HwIssue::new(
                    codes::DUPLICATE_PN_NAME,
                    format!("{ip_path}.pn_name"),
                    format!("PROFINET name `{pn}` is already used at {first}"),
                ));
            }
        }
    }
    out
}
