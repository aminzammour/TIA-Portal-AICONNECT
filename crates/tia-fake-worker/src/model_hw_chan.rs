//! Channels of the fake hardware model (`hw.list_channels`, `scope: channel`,
//! `docs/worker-protocol.md` §6.10). A plugged module whose catalog entry has a channel template gets
//! those channels; attribute names, types, enum members and the values a module accepts come only
//! from the T3 run on real V21 (docs/verified-facts.md), never invented.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tia_protocol::{HW_MAX_CHANNELS, HwAttributeInfo, HwChannelInfo, HwListChannelsResult, ObjectPath};

use super::{AttrDef, Ty, def};
use crate::error::{FakeError, FakeResult};
use crate::model::FakeProject;

/// One attribute of a fake channel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FakeChannelAttr {
    pub name: String,
    pub value: Value,
    pub writable: bool,
    /// .NET type name as the real worker reports it.
    pub type_name: String,
    /// Every member of the attribute's enum type (empty: not an enum).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub members: Vec<String>,
    /// The members this module accepts (empty: every member).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub accepted: Vec<String>,
    /// Integral code attribute: the HW enum listing its possible values (`value_enum`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value_enum: Option<String>,
    /// Reported only while `OperatingType` is not `Deactivated` (T3 2026-12-14).
    #[serde(default)]
    pub requires_active: bool,
}

/// One `Channel` of a device item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FakeChannel {
    pub number: i64,
    pub io_type: String,
    pub r#type: String,
    pub attrs: Vec<FakeChannelAttr>,
}

impl FakeChannel {
    /// The attributes `GetAttributeInfos()` reports now: with `OperatingType` `Deactivated` the
    /// range and the reaction to CPU STOP are gone (T3 2026-12-14).
    fn visible(&self) -> impl Iterator<Item = &FakeChannelAttr> {
        let deactivated = self
            .attrs
            .iter()
            .any(|a| a.name == "OperatingType" && a.value == json!("Deactivated"));
        self.attrs
            .iter()
            .filter(move |a| !(deactivated && a.requires_active))
    }
}

/// Type identifier of the ET 200SP AQ 2xI ST as the V21 catalog reports it.
pub(super) const AQ_TYPE: &str = "OrderNumber:6ES7 135-6GB00-0BA1/V1.0";

fn attr(name: &str, value: Value, type_name: &str) -> FakeChannelAttr {
    FakeChannelAttr {
        name: name.into(),
        value,
        writable: false,
        type_name: type_name.into(),
        members: Vec::new(),
        accepted: Vec::new(),
        value_enum: None,
        requires_active: false,
    }
}

fn code(
    name: &str,
    value: &str,
    members: &[&str],
    accepted: &[&str],
    requires_active: bool,
) -> FakeChannelAttr {
    FakeChannelAttr {
        writable: true,
        members: members.iter().map(|s| (*s).to_owned()).collect(),
        accepted: accepted.iter().map(|s| (*s).to_owned()).collect(),
        value_enum: Some(name.into()),
        requires_active,
        ..attr(name, json!(value), "UInt64")
    }
}

/// The channels a freshly plugged module of `type_identifier` has on its built-in sub item.
/// AQ 2xI ST (T3 V21 2026-12-14, run 20261214-disc-chan): two analog output channels with exactly
/// these attributes and defaults; the accepted codes are the ones real TIA took (OperatingType 0 / 2,
/// OperatingRange 15 / 16 / 17, ReactionToCpuStop 1 / 6 / 16), named by the HW enums of the same
/// name. FAKE: `members` lists only a few members of those enums (real: every member, e.g. 112 for
/// `OperatingRange`).
pub(super) fn module_channels(type_identifier: &str) -> Vec<FakeChannel> {
    if !type_identifier.eq_ignore_ascii_case(AQ_TYPE) {
        return Vec::new();
    }
    (0..2)
        .map(|n| FakeChannel {
            number: n,
            io_type: "output".into(),
            r#type: "analog".into(),
            attrs: vec![
                attr("ChannelAddress", json!(-1), "Int64"),
                attr("ChannelWidth", json!(16), "UInt64"),
                FakeChannelAttr {
                    members: ["Complex", "Input", "None", "Output"].map(str::to_owned).to_vec(),
                    ..attr("IoType", json!("Output"), "ChannelIoType")
                },
                attr("Number", json!(n), "Int32"),
                code(
                    "OperatingRange",
                    "Value4To20mA",
                    &[
                        "Deactivated",
                        "PlusMinus10V",
                        "PlusMinus20mA",
                        "Value0To20mA",
                        "Value1To5V",
                        "Value4To20mA",
                    ],
                    &["PlusMinus20mA", "Value0To20mA", "Value4To20mA"],
                    true,
                ),
                code(
                    "OperatingType",
                    "Current",
                    &["Current", "Deactivated", "Voltage"],
                    &["Current", "Deactivated"],
                    false,
                ),
                code(
                    "ReactionToCpuStop",
                    "Shutdown",
                    &[
                        "KeepLastValue",
                        "OutputSubstituteValue",
                        "Shutdown",
                        "SubstituteAValue",
                    ],
                    &["KeepLastValue", "OutputSubstituteValue", "Shutdown"],
                    true,
                ),
                FakeChannelAttr {
                    members: ["Analog", "Digital", "None", "Technology"]
                        .map(str::to_owned)
                        .to_vec(),
                    ..attr("Type", json!("Analog"), "ChannelType")
                },
            ],
        })
        .collect()
}

impl FakeProject {
    fn channel_info(path: &ObjectPath, index: usize, c: &FakeChannel, infos: bool) -> HwChannelInfo {
        HwChannelInfo {
            item: path.clone(),
            index: u32::try_from(index).unwrap_or(u32::MAX),
            number: Some(c.number),
            io_type: c.io_type.clone(),
            r#type: c.r#type.clone(),
            attributes: c.visible().map(|a| (a.name.clone(), a.value.clone())).collect(),
            infos: infos.then(|| {
                let mut v: Vec<HwAttributeInfo> = c
                    .visible()
                    .map(|a| HwAttributeInfo {
                        name: a.name.clone(),
                        access: if a.writable { "readwrite" } else { "read" }.into(),
                        r#type: Some(a.type_name.clone()),
                        value_enum: a.value_enum.clone(),
                        enum_values: (!a.members.is_empty()).then(|| {
                            let mut m = a.members.clone();
                            m.sort();
                            m
                        }),
                    })
                    .collect();
                v.sort_by(|a, b| a.name.cmp(&b.name));
                v
            }),
        }
    }

    fn item_channel_list(&self, dev: usize, chain: &[usize]) -> &[FakeChannel] {
        self.hw_item(dev, chain)
            .hw
            .as_ref()
            .map_or(&[], |h| h.channels.as_slice())
    }

    /// `DeviceItem.Channels` of one item (for `hw.describe`).
    pub(super) fn item_channels(&self, dev: usize, chain: &[usize]) -> Vec<HwChannelInfo> {
        if chain.is_empty() {
            return Vec::new();
        }
        let path = self.item_path(dev, chain);
        self.item_channel_list(dev, chain)
            .iter()
            .enumerate()
            .map(|(i, c)| Self::channel_info(&path, i, c, false))
            .collect()
    }

    /// `hw.list_channels`.
    pub fn hw_list_channels(
        &self,
        path: &ObjectPath,
        recursive: bool,
        infos: bool,
    ) -> FakeResult<HwListChannelsResult> {
        let (dev, chain) = self.resolve_hw(path)?;
        let mut channels = Vec::new();
        for (p, d, c) in self.hw_walk() {
            let mine = d == dev
                && c.starts_with(&chain)
                && (c.len() == chain.len() || (recursive && c.len() > chain.len()));
            if !mine {
                continue;
            }
            for (i, ch) in self.item_channel_list(d, &c).iter().enumerate() {
                channels.push(Self::channel_info(&p, i, ch, infos));
            }
        }
        channels.sort_by(|a, b| {
            a.item
                .to_string()
                .cmp(&b.item.to_string())
                .then(a.index.cmp(&b.index))
        });
        let max = HW_MAX_CHANNELS as usize;
        let truncated = channels.len() > max;
        channels.truncate(max);
        Ok(HwListChannelsResult { channels, truncated })
    }

    /// `scope: channel` target check: the item exists and has `index`.
    pub(super) fn channel_target(
        &self,
        path: &ObjectPath,
        index: u32,
    ) -> FakeResult<(usize, Vec<usize>, usize)> {
        let (dev, chain) = self.resolve_hw_item(path)?;
        let count = self.item_channel_list(dev, &chain).len();
        Self::element_check(path, index, count, "channel")
            .map_err(|e| e.with_hint("list the channels with tia_hw(action=list_channels)"))?;
        Ok((dev, chain, index as usize))
    }

    /// Attributes of `scope: channel`.
    pub(super) fn channel_defs(&self, dev: usize, chain: &[usize], index: usize) -> Vec<AttrDef> {
        self.item_channel_list(dev, chain)[index]
            .visible()
            .map(|a| {
                let ty = if a.members.is_empty() {
                    match a.value {
                        Value::Bool(_) => Ty::Bool,
                        Value::Number(_) => Ty::Int,
                        _ => Ty::Str,
                    }
                } else {
                    Ty::Members(a.members.clone())
                };
                def(&a.name, a.value.clone(), a.writable, ty)
            })
            .collect()
    }

    /// Writes one channel attribute; a member the module does not accept is refused like real TIA.
    pub(super) fn store_channel(
        &mut self,
        dev: usize,
        chain: &[usize],
        index: usize,
        name: &str,
        value: &Value,
    ) -> FakeResult<()> {
        let attr = self.item_channel_list(dev, chain)[index]
            .attrs
            .iter()
            .find(|a| a.name == name)
            .cloned()
            .ok_or_else(|| FakeError::validation(format!("`{name}` is not a channel attribute")))?;
        let s = value.as_str().unwrap_or_default();
        if !attr.accepted.is_empty() && !attr.accepted.iter().any(|a| a == s) {
            let what = attr.value_enum.as_deref().unwrap_or("the enum");
            return Err(FakeError::validation(format!(
                "TIA rejected `{name}` = {value}: Error when calling method 'set_{name}' (FAKE message)"
            ))
            .with_hint(format!(
                "the value is a member of {what} but this module does not accept it in its current configuration \
                 (Openness does not report the subset a module accepts); earlier values of this call were restored"
            ))
            .with_details(json!({ "attribute": name, "restored": [], "value_enum": attr.value_enum, "current": attr.value })));
        }
        if let Some(h) = self.hw_item_mut(dev, chain).hw.as_mut()
            && let Some(a) = h.channels[index].attrs.iter_mut().find(|a| a.name == name)
        {
            a.value = value.clone();
        }
        Ok(())
    }
}
