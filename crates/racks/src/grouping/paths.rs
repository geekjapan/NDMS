// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Address {
    pub family: Family,
    pub index: usize,
    pub chain: Option<i32>,
    pub slot: i32,
}

impl Address {
    pub fn flat(family: Family, index: usize) -> Self {
        Self {
            family,
            index,
            chain: None,
            slot: -1,
        }
    }

    pub fn nested(host: i32, chain: i32, slot: i32) -> Option<Self> {
        let (family, index) = match host {
            -1 => (Family::Instrument, 0),
            0.. => (Family::Effect, host as usize),
            host if host <= DRUM_BASE => (
                Family::Instrument,
                (i64::from(DRUM_BASE) - i64::from(host) + 1) as usize,
            ),
            host if host <= MIDI_BASE => (Family::Midi, (MIDI_BASE - host) as usize),
            _ => return None,
        };
        Some(Self {
            family,
            index,
            chain: Some(chain),
            slot,
        })
    }

    fn read(node: &Value, keys: [&str; 3], family: Family) -> Option<Self> {
        let [host, chain, slot] = keys;
        let device = read_i32(node, host, -1);
        let chain = read_i32(node, chain, -1);
        if chain >= 0 {
            Self::nested(device, chain, read_i32(node, slot, 0))
        } else {
            flat_address(family, device)
        }
    }

    fn write(self, node: &mut Value, [host, chain, slot]: [&str; 3]) {
        node[host] = json!(if self.chain.is_some() {
            if self.family == Family::Instrument && self.index > 0 {
                (i64::from(DRUM_BASE) - self.index as i64 + 1) as i32
            } else {
                self.family.host(self.index)
            }
        } else if self.family == Family::Instrument {
            -1
        } else {
            self.index as i32
        });
        if let Some(value) = self.chain {
            node[chain] = json!(value);
            node[slot] = json!(self.slot);
        } else {
            node.as_object_mut().unwrap().remove(chain);
            node.as_object_mut().unwrap().remove(slot);
        }
    }
}

fn flat_address(family: Family, index: i32) -> Option<Address> {
    Some(Address::flat(
        family,
        if family == Family::Instrument {
            0
        } else {
            usize::try_from(index).ok()?
        },
    ))
}

pub fn automation_address(lane: &Value) -> Option<Address> {
    let device = read_i32(lane, "deviceIndex", -1);
    let family = match read_i32(lane, "target", -1) {
        2 if device == -1 => Family::Instrument,
        2 => Family::Effect,
        3 if device == -1 => Family::Instrument,
        3 => Family::Effect,
        4 => Family::Midi,
        _ => return None,
    };
    Address::read(lane, ["deviceIndex", "chain", "slot"], family)
}

pub fn set_automation_address(lane: &mut Value, address: Address) {
    address.write(lane, ["deviceIndex", "chain", "slot"]);
}

pub fn cc_address(row: &Value, nested: bool) -> Option<Address> {
    Address::read(row, cc_fields(nested), Family::Effect)
}

fn cc_fields(nested: bool) -> [&'static str; 3] {
    if nested {
        ["destDevice", "destChain", "destSlot"]
    } else {
        ["ccDestDevice", "ccDestChain", "ccDestSlot"]
    }
}

pub fn set_cc_address(row: &mut Value, nested: bool, address: Option<Address>) {
    let fields = cc_fields(nested);
    if let Some(address) = address {
        address.write(row, fields);
    } else {
        row[fields[0]] = json!(-1);
        let object = row.as_object_mut().unwrap();
        object.remove(fields[1]);
        object.remove(fields[2]);
        row[if nested { "param" } else { "ccDestParam" }] = json!(-1);
    }
}

fn bus_target(row: &Value, current: LinkOwner) -> Option<LinkOwner> {
    match read_i32(row, "targetTrack", -1) {
        -2 => Some(LinkOwner::Master),
        -1 => Some(current),
        value => usize::try_from(value).ok().map(LinkOwner::Track),
    }
}

fn cv_family(row: &Value) -> Option<Family> {
    Family::from_code(match read_i32(row, "targetKind", 0) {
        0 => 0,
        1 => 2,
        2 => 1,
        _ => return None,
    })
}

/// The devices at the two ends of a CV link that `owner` stores: its source, then its target.
pub fn cv_ends(row: &Value, owner: LinkOwner) -> [Option<(LinkOwner, Address)>; 2] {
    let source = (read_i32(row, "sourceKind", 0) == 1)
        .then(|| {
            Address::read(
                row,
                ["sourceDevice", "sourceChain", "sourceSlot"],
                Family::Effect,
            )
        })
        .flatten()
        .map(|address| (owner, address));
    let target = bus_target(row, owner)
        .zip(cv_family(row).and_then(|family| {
            Address::read(row, ["device", "targetChain", "targetSlot"], family)
        }));
    [source, target]
}

/// The rack that holds the Arp of a nested CC route.
pub fn cc_route_host(row: &Value) -> Option<Address> {
    flat_host(row)
}

fn flat_host(row: &Value) -> Option<Address> {
    let host = read_i32(row, "host", 0);
    if host <= DRUM_BASE {
        return None;
    }
    Address::nested(host, read_i32(row, "chain", 0), 0)
}

pub fn remap(
    manifest: &mut Value,
    edited: LinkOwner,
    map: impl Fn(Address) -> Option<Address>,
) -> Result<bool, RackError> {
    let mut disconnected = false;
    let count = list(manifest, "tracks").len();
    for current in (0..count).map(LinkOwner::Track).chain([LinkOwner::Master]) {
        if current == LinkOwner::Master && manifest["master"].is_null() {
            continue;
        }
        let bus = bus_mut(manifest, current)?;
        if current == edited {
            retain(bus, "automation", |lane| {
                let Some(address) = automation_address(lane) else {
                    return true;
                };
                let Some(mapped) = map(address) else {
                    return false;
                };
                if mapped != address {
                    set_automation_address(lane, mapped);
                }
                true
            })?;
            retain(bus, "nestedSidechains", |row| {
                let Some(mut address) = flat_host(row) else {
                    return true;
                };
                address.slot = read_i32(row, "slot", 0);
                let Some(mapped) = map(address) else {
                    return false;
                };
                if mapped != address {
                    write_nested_host(row, mapped, "slot");
                }
                true
            })?;
            retain(bus, "nestedCcRoutes", |row| {
                let Some(mut address) = flat_host(row) else {
                    return true;
                };
                address.slot = MIDI_BASE - read_i32(row, "index", 0).max(0);
                let Some(mapped) = map(address) else {
                    return false;
                };
                if mapped != address {
                    row["host"] = json!(mapped.family.host(mapped.index));
                    row["chain"] = json!(mapped.chain.unwrap_or(0));
                    row["index"] = json!(MIDI_BASE - mapped.slot);
                }
                if let Some(address) = cc_address(row, true) {
                    if let Some(mapped) = map(address) {
                        if mapped != address {
                            set_cc_address(row, true, Some(mapped));
                        }
                    } else {
                        disconnected = true;
                        return false;
                    }
                }
                true
            })?;
            if let Some(effects) = bus.get_mut("midiEffects").and_then(Value::as_array_mut) {
                for effect in effects {
                    if let Some(address) = cc_address(effect, false) {
                        let mapped = map(address);
                        disconnected |= mapped.is_none();
                        if mapped != Some(address) {
                            set_cc_address(effect, false, mapped);
                        }
                    }
                }
            }
        }
        retain(bus, "cvLinks", |row| {
            if current == edited
                && read_i32(row, "sourceKind", 0) == 1
                && let Some(source) = Address::read(
                    row,
                    ["sourceDevice", "sourceChain", "sourceSlot"],
                    Family::Effect,
                )
            {
                let Some(mapped) = map(source) else {
                    disconnected = true;
                    return false;
                };
                if mapped != source {
                    mapped.write(row, ["sourceDevice", "sourceChain", "sourceSlot"]);
                }
            }
            if bus_target(row, current) == Some(edited)
                && let Some(family) = cv_family(row)
                && let Some(target) =
                    Address::read(row, ["device", "targetChain", "targetSlot"], family)
            {
                let Some(mapped) = map(target) else {
                    disconnected = true;
                    return false;
                };
                if mapped != target {
                    mapped.write(row, ["device", "targetChain", "targetSlot"]);
                }
            }
            true
        })?;
    }
    Ok(disconnected)
}

fn write_nested_host(row: &mut Value, address: Address, field: &str) {
    row["host"] = json!(address.family.host(address.index));
    row["chain"] = json!(address.chain.unwrap_or(0));
    row[field] = json!(address.slot);
}

pub fn retain(
    node: &mut Value,
    field: &str,
    action: impl FnMut(&mut Value) -> bool,
) -> Result<(), RackError> {
    if node[field].is_null() {
        return Ok(());
    }
    let mut action = action;
    list_mut(node, field)?.retain_mut(&mut action);
    Ok(())
}

pub fn insert(family: Family, at: usize, count: usize) -> impl Fn(Address) -> Option<Address> {
    move |mut address| {
        if address.family == family && address.index >= at {
            address.index += count;
        }
        Some(address)
    }
}

pub fn erase(family: Family, at: usize) -> impl Fn(Address) -> Option<Address> {
    move |mut address| {
        if address.family != family {
            return Some(address);
        }
        if address.index == at {
            return None;
        }
        if address.index > at {
            address.index -= 1;
        }
        Some(address)
    }
}
