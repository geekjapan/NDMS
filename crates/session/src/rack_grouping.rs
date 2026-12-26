// SPDX-License-Identifier: AGPL-3.0-only
// Rack grouping adapted from Nota DAW, Copyright (c) 2026 Nota DAW Team and contributors.

use std::borrow::Cow;

use serde_json::Value;

use ndms_racks::{
    RackError, RackKind,
    grouping::{self, Family, Run, Ungrouped},
    links::LinkOwner,
};

use crate::{DeviceId, DeviceKind, ProjectSession, SessionError, Stamp, TrackId};

impl ProjectSession {
    pub fn group_devices(
        &mut self,
        stamp: Stamp,
        track: Option<TrackId>,
        midi: (i32, i32),
        instrument: bool,
        effects: (i32, i32),
    ) -> Result<(RackKind, usize), SessionError> {
        self.check_stamp(stamp)?;
        let owner = self.rack_owner(track)?;
        let plan =
            grouping::plan_group(self.document().manifest(), owner, midi, instrument, effects)?;
        let node = bus(self.document().manifest(), owner);
        if crate::identity::items(&node["devices"])[plan.effects.first..plan.effects.end()]
            .iter()
            .any(unavailable_effect)
            || instrument && unavailable_instrument(&node["instrument"])
        {
            return Err(SessionError::InvalidEdit(
                "use the desktop to regroup hosted or Custom devices",
            ));
        }
        let preview = self.build_preview(
            stamp,
            |edit| {
                edit.document = Cow::Owned(grouping::group(
                    &edit.document,
                    &mut edit.manifest,
                    owner,
                    plan,
                )?);
                if let LinkOwner::Track(track) = owner {
                    let ids = &mut edit.ids.0[track];
                    for (kind, run, insert) in [
                        (DeviceKind::Midi, plan.midi, plan.family == Family::Midi),
                        (
                            DeviceKind::Audio,
                            plan.effects,
                            plan.family == Family::Effect,
                        ),
                    ] {
                        let Run { first, count } = run;
                        ids.device_chain_mut(kind)
                            .splice(first..first + count, insert.then(DeviceId::new));
                    }
                    if instrument {
                        ids.instrument = Some(DeviceId::new());
                    }
                }
                Ok(())
            },
            false,
        )?;
        self.commit_preview(preview)?;
        Ok((plan.kind, plan.index))
    }

    pub fn ungroup_rack(
        &mut self,
        stamp: Stamp,
        track: Option<TrackId>,
        family: Family,
        index: usize,
    ) -> Result<Ungrouped, SessionError> {
        self.check_stamp(stamp)?;
        let owner = self.rack_owner(track)?;
        let (kind, field) = match family {
            Family::Effect => (RackKind::Audio, "devices"),
            Family::Midi => (RackKind::Midi, "midiEffects"),
            Family::Instrument => (RackKind::Instrument, "instrument"),
        };
        let manifest = self.document().manifest();
        let node = bus(manifest, owner);
        let row = if family == Family::Instrument {
            &node[field]
        } else {
            &node[field][index]
        };
        match family {
            Family::Effect if row["builtinKind"].as_i64() == Some(5) => (),
            Family::Midi if row["kind"].as_i64() == Some(6) => (),
            Family::Instrument if row["kind"].as_i64() == Some(3) => (),
            Family::Instrument if row["kind"].as_i64() == Some(4) => {
                return Err(RackError::Invalid("a Drum Rack cannot be ungrouped").into());
            }
            _ => return Err(RackError::Invalid("that device is not a rack").into()),
        }
        let state = match &row["state"] {
            Value::Null => None,
            value => Some(
                value
                    .as_str()
                    .ok_or(SessionError::MalformedField("rack state"))?,
            ),
        };
        let rack = ndms_racks::read_state(self.document(), kind, state)?;
        if let [chain] = rack.chains.as_slice()
            && (chain
                .effects
                .iter()
                .any(|child| !child.plugin_id.is_empty() || child.kind == 28)
                || !chain.instrument.plugin_id.is_empty())
        {
            return Err(SessionError::InvalidEdit(
                "use the desktop to ungroup hosted or Custom devices",
            ));
        }
        let mut receipt = None;
        let preview = self.build_preview(
            stamp,
            |edit| {
                let (document, result) = grouping::ungroup(
                    &edit.document,
                    &mut edit.manifest,
                    owner,
                    family,
                    index,
                    &rack,
                )?;
                if let LinkOwner::Track(track) = owner {
                    let ids = &mut edit.ids.0[track];
                    let audio_ids = (0..result.audio_count).map(|_| DeviceId::new());
                    let midi_ids = (0..result.midi_count).map(|_| DeviceId::new());
                    match family {
                        Family::Effect => {
                            ids.audio_devices.splice(index..=index, audio_ids);
                        }
                        Family::Midi => {
                            ids.midi_devices.splice(index..=index, midi_ids);
                        }
                        Family::Instrument => {
                            ids.instrument = Some(DeviceId::new());
                            ids.audio_devices.splice(..0, audio_ids);
                            ids.midi_devices.extend(midi_ids);
                        }
                    }
                }
                edit.document = Cow::Owned(document);
                receipt = Some(result);
                Ok(())
            },
            false,
        )?;
        self.commit_preview(preview)?;
        Ok(receipt.expect("rack edit receipt"))
    }

    fn rack_owner(&self, track: Option<TrackId>) -> Result<LinkOwner, SessionError> {
        track.map_or(Ok(LinkOwner::Master), |id| {
            self.track_index(id)
                .map(LinkOwner::Track)
                .ok_or(SessionError::UnknownTrack(id))
        })
    }
}

fn bus(manifest: &Value, owner: LinkOwner) -> &Value {
    match owner {
        LinkOwner::Master => &manifest["master"],
        LinkOwner::Track(track) => &manifest["tracks"][track],
    }
}

fn unavailable_effect(row: &Value) -> bool {
    hosted(row) || row["builtinKind"].as_i64() == Some(28)
}

fn unavailable_instrument(row: &Value) -> bool {
    hosted(row) || matches!(row["kind"].as_i64(), Some(19 | 20))
}

fn hosted(row: &Value) -> bool {
    row["pluginId"].as_str().is_some_and(|id| !id.is_empty())
}
