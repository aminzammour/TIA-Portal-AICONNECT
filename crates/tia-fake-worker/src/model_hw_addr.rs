//! I/O addresses of the fake hardware model (`hw.list_addresses`, `scope: address`,
//! `docs/worker-protocol.md` §6.9). FAKE: a plugged DI / DQ module gets one input / output address
//! of 1 (byte) on its built-in submodule, at the lowest free start address of that I/O area of the
//! project; `StartAddress` is writable (an overlap with another address of the same area is
//! rejected), `Length` and `IoType` are read-only. Which item owns the address on real TIA, the
//! unit of `Length` and the other attributes of an `Address` come from the T3 run
//! (docs/verified-facts.md); the fake reports none of the dynamic attributes.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tia_protocol::{HW_MAX_ADDRESSES, HwAddressInfo, HwListAddressesResult, ObjectPath};

use super::{AttrDef, CatEntry, Ty, def};
use crate::error::{FakeError, FakeResult};
use crate::model::FakeProject;

/// One `Address` of a device item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FakeAddress {
    /// Stable `io_type` strings (`input`, `output`, ...).
    pub io_type: Vec<String>,
    /// Start byte.
    pub start: i64,
    /// Length in bits, as `Address.Length` reports it on V21 (DI 8x24VDC: 8; T3 2026-12-11).
    pub length: i64,
}

impl FakeAddress {
    fn area(&self) -> &str {
        self.io_type.first().map_or("", String::as_str)
    }

    /// Bytes the address occupies.
    fn bytes(&self) -> i64 {
        (self.length + 7) / 8
    }

    /// Whether `[start, start + bytes)` overlaps this address's bytes.
    fn overlaps(&self, start: i64, bytes: i64) -> bool {
        start < self.start + self.bytes() && self.start < start + bytes
    }
}

/// The address a new module of catalog entry `e` gets, `(io type, Length in bits)` (none for CPUs and
/// interface modules). DI / DQ 8x: 8 bits; AQ 2xI ST: 32 bits (T3 2026-12-14).
pub(super) fn module_address_kind(e: &CatEntry) -> Option<(&'static str, i64)> {
    if e.type_name.starts_with("DI ") {
        Some(("input", 8))
    } else if e.type_name.starts_with("DQ ") {
        Some(("output", 8))
    } else if e.type_name.starts_with("AQ ") {
        Some(("output", 32))
    } else {
        None
    }
}

impl FakeProject {
    /// Every address of the project: `(item path, device, chain, index, address)`.
    fn all_addresses(&self) -> Vec<(ObjectPath, usize, Vec<usize>, usize, FakeAddress)> {
        let mut out = Vec::new();
        for (p, d, c) in self.hw_walk() {
            if let Some(h) = self.hw_item(d, &c).hw.as_ref() {
                for (i, a) in h.addresses.iter().enumerate() {
                    out.push((p.clone(), d, c.clone(), i, a.clone()));
                }
            }
        }
        out
    }

    /// Lowest free start address of `area` for `length` bytes.
    pub(super) fn free_start(&self, area: &str, length: i64) -> i64 {
        let used: Vec<FakeAddress> = self
            .all_addresses()
            .into_iter()
            .map(|(.., a)| a)
            .filter(|a| a.area() == area)
            .collect();
        let mut start = 0;
        while used.iter().any(|a| a.overlaps(start, length)) {
            start += 1;
        }
        start
    }

    fn address_info(&self, path: &ObjectPath, index: usize, a: &FakeAddress) -> HwAddressInfo {
        HwAddressInfo {
            item: path.clone(),
            index: u32::try_from(index).unwrap_or(u32::MAX),
            io_type: a.io_type.clone(),
            start_address: Some(a.start),
            length: Some(a.length),
            controllers: Vec::new(),
            attributes: std::collections::BTreeMap::new(),
        }
    }

    /// `DeviceItem.Addresses` of one item (for `hw.describe`).
    pub(super) fn item_addresses(&self, dev: usize, chain: &[usize]) -> Vec<HwAddressInfo> {
        if chain.is_empty() {
            return Vec::new();
        }
        let path = self.item_path(dev, chain);
        self.hw_item(dev, chain)
            .hw
            .as_ref()
            .map(|h| {
                h.addresses
                    .iter()
                    .enumerate()
                    .map(|(i, a)| self.address_info(&path, i, a))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// `hw.list_addresses`.
    pub fn hw_list_addresses(&self, path: &ObjectPath, recursive: bool) -> FakeResult<HwListAddressesResult> {
        let (dev, chain) = self.resolve_hw(path)?;
        let mut addresses: Vec<HwAddressInfo> = self
            .all_addresses()
            .into_iter()
            .filter(|(_, d, c, ..)| {
                *d == dev
                    && c.starts_with(&chain)
                    && (c.len() == chain.len() || (recursive && c.len() > chain.len()))
            })
            .map(|(p, _, _, i, a)| self.address_info(&p, i, &a))
            .collect();
        addresses.sort_by(|a, b| {
            a.item
                .to_string()
                .cmp(&b.item.to_string())
                .then(a.index.cmp(&b.index))
        });
        let max = HW_MAX_ADDRESSES as usize;
        let truncated = addresses.len() > max;
        addresses.truncate(max);
        Ok(HwListAddressesResult { addresses, truncated })
    }

    /// `scope: address` target check: the item exists and has `index`.
    pub(super) fn address_target(
        &self,
        path: &ObjectPath,
        index: u32,
    ) -> FakeResult<(usize, Vec<usize>, usize)> {
        let (dev, chain) = self.resolve_hw_item(path)?;
        let count = self
            .hw_item(dev, &chain)
            .hw
            .as_ref()
            .map_or(0, |h| h.addresses.len());
        Self::element_check(path, index, count, "address")?;
        Ok((dev, chain, index as usize))
    }

    fn address(&self, dev: usize, chain: &[usize], index: usize) -> &FakeAddress {
        &self.hw_item(dev, chain).hw.as_ref().expect("checked").addresses[index]
    }

    /// Attributes of `scope: address`.
    pub(super) fn address_defs(&self, dev: usize, chain: &[usize], index: usize) -> Vec<AttrDef> {
        let a = self.address(dev, chain, index);
        vec![
            def("IoType", json!(a.io_type.join(",")), false, Ty::Str),
            def("Length", json!(a.length), false, Ty::Int),
            def("StartAddress", json!(a.start), true, Ty::Int),
        ]
    }

    /// Writes `StartAddress` (the only writable address attribute of the fake).
    pub(super) fn store_address(
        &mut self,
        dev: usize,
        chain: &[usize],
        index: usize,
        name: &str,
        value: &Value,
    ) -> FakeResult<()> {
        let rejected = |why: String| {
            FakeError::validation(format!("TIA rejected `{name}` = {value}: {why}"))
                .with_hint("earlier values of this call were restored")
                .with_details(json!({ "attribute": name, "restored": [] }))
        };
        if name != "StartAddress" {
            return Err(rejected("not writable".into()));
        }
        let start = value.as_i64().unwrap_or(-1);
        if start < 0 {
            return Err(rejected("the start address must not be negative".into()));
        }
        let me = self.address(dev, chain, index).clone();
        let clash = self.all_addresses().into_iter().find(|(_, d, c, i, a)| {
            !(*d == dev && c == chain && *i == index)
                && a.area() == me.area()
                && a.overlaps(start, me.bytes())
        });
        if let Some((p, ..)) = clash {
            return Err(rejected(format!("the address range is already used by `{p}`")));
        }
        if let Some(h) = self.hw_item_mut(dev, chain).hw.as_mut() {
            h.addresses[index].start = start;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use tia_protocol::{
        ErrorCode, HwAttributeValue, HwCreateDeviceParams, HwGetAttributesParams, HwScope,
        HwSetAttributesParams,
    };

    use super::*;

    fn p(s: &str) -> ObjectPath {
        ObjectPath::parse(s).unwrap()
    }

    const DI: &str = "OrderNumber:6ES7 131-6BF01-0BA0/V0.0";
    const DQ: &str = "OrderNumber:6ES7 132-6BF01-0BA0/V0.0";

    fn et() -> FakeProject {
        let mut m = FakeProject::empty("T", "T");
        m.hw_create_device(&HwCreateDeviceParams {
            type_identifier: super::super::IM_TYPE.into(),
            name: "ET_1".into(),
            item_name: Some("IM_1".into()),
            empty: false,
            dry_run: false,
        })
        .unwrap();
        for (t, n, pos) in [(DI, "DI_1", 1), (DI, "DI_2", 2), (DQ, "DQ_1", 3)] {
            m.hw_plug_module(&p("Devices/ET_1/Rack_0"), t, n, pos).unwrap();
        }
        m
    }

    #[test]
    fn plugged_modules_get_addresses_listed_and_described() {
        let m = et();
        let r = m.hw_list_addresses(&p("Devices/ET_1"), true).unwrap();
        let brief: Vec<(String, Vec<String>, Option<i64>)> = r
            .addresses
            .iter()
            .map(|a| (a.item.to_string(), a.io_type.clone(), a.start_address))
            .collect();
        assert_eq!(
            brief,
            [
                (
                    "Devices/ET_1/DI_1/DI_1".to_owned(),
                    vec!["input".to_owned()],
                    Some(0)
                ),
                (
                    "Devices/ET_1/DI_2/DI_2".to_owned(),
                    vec!["input".to_owned()],
                    Some(1)
                ),
                (
                    "Devices/ET_1/DQ_1/DQ_1".to_owned(),
                    vec!["output".to_owned()],
                    Some(0)
                ),
            ]
        );
        assert!(!r.truncated);
        assert!(
            m.hw_list_addresses(&p("Devices/ET_1/DI_1"), false)
                .unwrap()
                .addresses
                .is_empty()
        );
        assert_eq!(
            m.hw_list_addresses(&p("Devices/ET_1/DI_1"), true)
                .unwrap()
                .addresses
                .len(),
            1
        );
        let d = m.hw_describe(&p("Devices/ET_1/DI_2/DI_2")).unwrap();
        assert_eq!(d.addresses.len(), 1);
        assert_eq!(d.addresses[0].length, Some(8));
        assert!(m.hw_describe(&p("Devices/ET_1")).unwrap().addresses.is_empty());
    }

    #[test]
    fn start_address_is_writable_with_overlap_check() {
        let mut m = et();
        let get = |m: &FakeProject, path: &str, index: u32| {
            m.hw_get_attributes(&HwGetAttributesParams {
                path: p(path),
                scope: HwScope::Address,
                index,
                service: None,
                names: None,
            })
        };
        let v = get(&m, "Devices/ET_1/DI_2/DI_2", 0).unwrap().values;
        assert_eq!(v["StartAddress"], json!(1));
        assert_eq!(
            get(&m, "Devices/ET_1/DI_2/DI_2", 1).unwrap_err().code,
            ErrorCode::NotFound
        );
        let set = |path: &str, v: i64| HwSetAttributesParams {
            path: p(path),
            scope: HwScope::Address,
            index: 0,
            service: None,
            values: vec![HwAttributeValue {
                name: "StartAddress".into(),
                value: json!(v),
            }],
            dry_run: false,
        };
        let r = m.hw_set_attributes(&set("Devices/ET_1/DI_2/DI_2", 20)).unwrap();
        assert_eq!(r.readback["StartAddress"], json!(20));
        let e = m
            .hw_set_attributes(&set("Devices/ET_1/DI_2/DI_2", 0))
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::ValidationFailed, "overlaps DI_1");
        // The output area is separate.
        assert!(
            m.hw_set_attributes(&set("Devices/ET_1/DQ_1/DQ_1", 20))
                .unwrap()
                .changed
        );
        let mut len = set("Devices/ET_1/DI_1/DI_1", 2);
        len.values[0].name = "Length".into();
        assert_eq!(
            m.hw_set_attributes(&len).unwrap_err().code,
            ErrorCode::UnsupportedByApi
        );
    }
}
