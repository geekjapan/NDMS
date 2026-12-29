// SPDX-License-Identifier: AGPL-3.0-only
// Rack grouping adapted from Nota DAW, Copyright (c) 2026 Nota DAW Team and contributors.

use std::borrow::Cow;

use serde_json::Value;

use ndms_racks::{
    Child, RackError, RackKind,
    grouping::{self, Family, Run, Ungrouped},
    links::LinkOwner,
};

use crate::{
    DeviceId, DeviceKind, PluginId, ProjectSession, SessionError, Stamp, TrackId, edit::Candidate,
};

pub(crate) mod cards;

#[derive(Clone, Copy)]
pub(crate) enum Scope<'a> {
    Builtins,
    DeviceCards,
    /// Remote edits. The caller authorizes each plug-in by ID and role.
    Approved(&'a dyn Fn(PluginId, DeviceKind) -> bool),
}

type Approved = Option<std::sync::Arc<[(PluginId, DeviceKind)]>>;

impl<'a> Scope<'a> {
    pub(crate) fn listed(approved: &Approved) -> impl Fn(PluginId, DeviceKind) -> bool {
        move |plugin, kind| (approved.iter()).any(|listed| listed.contains(&(plugin, kind)))
    }

    pub(crate) fn of(
        approved: &Approved,
        permits: &'a dyn Fn(PluginId, DeviceKind) -> bool,
    ) -> Self {
        match approved {
            Some(_) => Self::Approved(permits),
            None => Self::Builtins,
        }
    }
}

impl ProjectSession {
    pub fn group_devices(
        &mut self,
        stamp: Stamp,
        track: Option<TrackId>,
        midi: (i32, i32),
        instrument: bool,
        effects: (i32, i32),
    ) -> Result<(RackKind, usize), SessionError> {
        self.group_in_scope(stamp, track, midi, instrument, effects, Scope::Builtins)
    }

    /// Group with plug-ins and Custom audio effects. Every device in the run gets a new
    /// identity, so its playback needs fresh approval inside the rack.
    pub fn group_approved_devices(
        &mut self,
        stamp: Stamp,
        track: Option<TrackId>,
        midi: (i32, i32),
        instrument: bool,
        effects: (i32, i32),
        approved: impl Fn(PluginId, DeviceKind) -> bool,
    ) -> Result<(RackKind, usize), SessionError> {
        let scope = Scope::Approved(&approved);
        self.group_in_scope(stamp, track, midi, instrument, effects, scope)
    }

    fn group_in_scope(
        &mut self,
        stamp: Stamp,
        track: Option<TrackId>,
        midi: (i32, i32),
        instrument: bool,
        effects: (i32, i32),
        scope: Scope,
    ) -> Result<(RackKind, usize), SessionError> {
        self.check_stamp(stamp)?;
        let mut receipt = None;
        let preview = self.build_preview(
            stamp,
            |edit| {
                receipt = Some(edit.group_devices(track, midi, instrument, effects, scope)?);
                Ok(())
            },
            false,
        )?;
        self.commit_preview(preview)?;
        Ok(receipt.expect("rack edit receipt"))
    }

    pub fn preview_ungroup_device_card(&self, rack: DeviceId) -> Result<Ungrouped, SessionError> {
        let mut receipt = None;
        self.build_preview(
            self.stamp(),
            |edit| {
                edit.grouping_budget = Some(Default::default());
                receipt = Some(edit.ungroup_device_card(rack)?);
                Ok(())
            },
            false,
        )?;
        Ok(receipt.expect("rack edit receipt"))
    }

    pub fn ungroup_rack(
        &mut self,
        stamp: Stamp,
        track: Option<TrackId>,
        family: Family,
        index: usize,
    ) -> Result<Ungrouped, SessionError> {
        self.ungroup_in_scope(stamp, track, family, index, Scope::Builtins)
    }

    /// The counterpart of [`Self::group_approved_devices`]. The restored devices need
    /// fresh playback approval too.
    pub fn ungroup_approved_rack(
        &mut self,
        stamp: Stamp,
        track: Option<TrackId>,
        family: Family,
        index: usize,
        approved: impl Fn(PluginId, DeviceKind) -> bool,
    ) -> Result<Ungrouped, SessionError> {
        self.ungroup_in_scope(stamp, track, family, index, Scope::Approved(&approved))
    }

    fn ungroup_in_scope(
        &mut self,
        stamp: Stamp,
        track: Option<TrackId>,
        family: Family,
        index: usize,
        scope: Scope,
    ) -> Result<Ungrouped, SessionError> {
        self.check_stamp(stamp)?;
        let mut receipt = None;
        let preview = self.build_preview(
            stamp,
            |edit| {
                receipt = Some(edit.ungroup_rack(track, family, index, scope)?);
                Ok(())
            },
            false,
        )?;
        self.commit_preview(preview)?;
        Ok(receipt.expect("rack edit receipt"))
    }
}

impl Candidate<'_> {
    pub(crate) fn group_devices(
        &mut self,
        track: Option<TrackId>,
        midi: (i32, i32),
        instrument: bool,
        effects: (i32, i32),
        scope: Scope,
    ) -> Result<(RackKind, usize), SessionError> {
        let owner = self.rack_owner(track, scope)?;
        let plan = grouping::plan_group(&self.manifest, owner, midi, instrument, effects)?;
        let node = bus(&self.manifest, owner);
        let effects =
            &crate::identity::items(&node["devices"])[plan.effects.first..plan.effects.end()];
        let mut plugins = effects
            .iter()
            .map(|row| (row, DeviceKind::Audio))
            .chain(instrument.then_some((&node["instrument"], DeviceKind::Instrument)));
        match scope {
            Scope::Builtins
                if effects.iter().any(unavailable_effect)
                    || instrument && unavailable_instrument(&node["instrument"]) =>
            {
                return Err(SessionError::InvalidEdit(
                    "use the desktop to regroup hosted or Custom devices",
                ));
            }
            Scope::Approved(approved) => {
                plugins.try_for_each(|(row, kind)| match crate::hosted::id(row)? {
                    Some(plugin)
                        if !crate::hosted::supports(row, kind, plugin)
                            || !approved(plugin, kind) =>
                    {
                        Err(unapproved())
                    }
                    _ => Ok(()),
                })?;
            }
            _ => (),
        }
        let saved = if matches!(scope, Scope::Builtins) {
            Value::Null
        } else {
            cards::wrap(bus_mut(&mut self.manifest, owner), plan)?
        };
        self.document = Cow::Owned(grouping::group_with_budget(
            &self.document,
            &mut self.manifest,
            owner,
            plan,
            self.grouping_budget.as_mut(),
        )?);
        if saved.as_object().is_some_and(|map| !map.is_empty()) {
            let field = &mut bus_mut(&mut self.manifest, owner)[plan.family.field()];
            let row = if instrument {
                field
            } else {
                &mut field[plan.index]
            };
            row[cards::FIELD] = saved;
        }
        if let LinkOwner::Track(track) = owner {
            self.sync_track_sidecars()?;
            if instrument {
                remap_rack_devices(self, track, DeviceKind::Instrument, &[None])?;
            }
            for (kind, run, insert) in [
                (DeviceKind::Midi, plan.midi, plan.family == Family::Midi),
                (
                    DeviceKind::Audio,
                    plan.effects,
                    plan.family == Family::Effect,
                ),
            ] {
                let Run { first, count } = run;
                if count != 0 {
                    let old_count = self.ids.0[track].devices(kind).len();
                    let mapping: Vec<_> = (0..old_count)
                        .map(|old| {
                            if old < first {
                                Some(old)
                            } else if old >= first + count {
                                Some(old - count + usize::from(insert))
                            } else {
                                None
                            }
                        })
                        .collect();
                    remap_rack_devices(self, track, kind, &mapping)?;
                }
                self.ids.0[track]
                    .device_chain_mut(kind)
                    .splice(first..first + count, insert.then(DeviceId::new));
            }
            if instrument {
                self.ids.0[track].instrument = Some(DeviceId::new());
            }
        } else {
            self.ids
                .master_audio_devices_mut()
                .splice(plan.effects.first..plan.effects.end(), [DeviceId::new()]);
        }
        Ok((plan.kind, plan.index))
    }

    pub(crate) fn ungroup_device_card(
        &mut self,
        rack: DeviceId,
    ) -> Result<Ungrouped, SessionError> {
        let pos = crate::device::position(self, rack)?;
        let family = match pos.kind {
            DeviceKind::Audio => Family::Effect,
            DeviceKind::Midi => Family::Midi,
            DeviceKind::Instrument => Family::Instrument,
        };
        self.ungroup_rack(
            Some(self.ids.0[pos.track].id),
            family,
            pos.index,
            Scope::DeviceCards,
        )
    }

    pub(crate) fn ungroup_rack(
        &mut self,
        track: Option<TrackId>,
        family: Family,
        index: usize,
        scope: Scope,
    ) -> Result<Ungrouped, SessionError> {
        let owner = self.rack_owner(track, scope)?;
        let (kind, field) = match family {
            Family::Effect => (RackKind::Audio, "devices"),
            Family::Midi => (RackKind::Midi, "midiEffects"),
            Family::Instrument => (RackKind::Instrument, "instrument"),
        };
        let node = bus(&self.manifest, owner);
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
        let rack = match self.grouping_budget.as_mut() {
            Some(budget) => budget.read(&self.document, kind, state)?,
            None => ndms_racks::read_state(&self.document, kind, state)?,
        };
        if let [chain] = rack.chains.as_slice() {
            let mut children = (chain.effects.iter())
                .map(|child| (child, DeviceKind::Audio))
                .chain([(&chain.instrument, DeviceKind::Instrument)]);
            match scope {
                Scope::Builtins
                    if children.any(|(child, kind)| {
                        !child.plugin_id.is_empty() || kind == DeviceKind::Audio && child.kind == 28
                    }) =>
                {
                    return Err(SessionError::InvalidEdit(
                        "use the desktop to ungroup hosted or Custom devices",
                    ));
                }
                Scope::Approved(approved)
                    if !children.all(|(child, kind)| permitted(child, kind, approved)) =>
                {
                    return Err(unapproved());
                }
                _ => (),
            }
        }
        let saved = if matches!(scope, Scope::Builtins) {
            Value::Null
        } else {
            row[cards::FIELD].clone()
        };
        let (document, result) = grouping::ungroup(
            &self.document,
            &mut self.manifest,
            owner,
            family,
            index,
            &rack,
        )?;
        self.document = Cow::Owned(document);
        cards::restore(
            bus_mut(&mut self.manifest, owner),
            family,
            index,
            &result,
            &saved,
        );
        if let LinkOwner::Track(track) = owner {
            self.sync_track_sidecars()?;
            if family == Family::Instrument {
                remap_rack_devices(self, track, DeviceKind::Instrument, &[None])?;
                if result.audio_count > 0 {
                    let mapping: Vec<_> = (0..self.ids.0[track].audio_devices.len())
                        .map(|old| Some(old + result.audio_count))
                        .collect();
                    remap_rack_devices(self, track, DeviceKind::Audio, &mapping)?;
                }
            } else {
                let (stage, inserted) = if family == Family::Effect {
                    (DeviceKind::Audio, result.audio_count)
                } else {
                    (DeviceKind::Midi, result.midi_count)
                };
                let mapping: Vec<_> = (0..self.ids.0[track].devices(stage).len())
                    .map(|old| match old.cmp(&index) {
                        std::cmp::Ordering::Less => Some(old),
                        std::cmp::Ordering::Equal => None,
                        std::cmp::Ordering::Greater => Some(old - 1 + inserted),
                    })
                    .collect();
                remap_rack_devices(self, track, stage, &mapping)?;
            }
            let ids = &mut self.ids.0[track];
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
        } else {
            self.ids.master_audio_devices_mut().splice(
                index..=index,
                (0..result.audio_count).map(|_| DeviceId::new()),
            );
        }
        Ok(result)
    }

    fn rack_owner(&self, track: Option<TrackId>, scope: Scope) -> Result<LinkOwner, SessionError> {
        let Some(track) = track else {
            return Ok(LinkOwner::Master);
        };
        let track = self.track_index(track)?;
        let frozen = &self.manifest["tracks"][track]["frozenState"];
        if matches!(scope, Scope::DeviceCards) && !frozen.is_null() && frozen != "" {
            return Err(SessionError::InvalidEdit(
                "cannot regroup devices on a frozen track",
            ));
        }
        Ok(LinkOwner::Track(track))
    }
}

fn remap_rack_devices(
    edit: &mut Candidate<'_>,
    track: usize,
    kind: DeviceKind,
    mapping: &[Option<usize>],
) -> Result<(), SessionError> {
    crate::rack_transactions::midi_learn::remap_devices(
        edit.document.to_mut(),
        track,
        kind,
        mapping,
    )
}

fn bus(manifest: &Value, owner: LinkOwner) -> &Value {
    match owner {
        LinkOwner::Master => &manifest["master"],
        LinkOwner::Track(track) => &manifest["tracks"][track],
    }
}

fn bus_mut(manifest: &mut Value, owner: LinkOwner) -> &mut Value {
    match owner {
        LinkOwner::Master => &mut manifest["master"],
        LinkOwner::Track(track) => &mut manifest["tracks"][track],
    }
}

fn permitted(
    child: &Child,
    kind: DeviceKind,
    approved: &dyn Fn(PluginId, DeviceKind) -> bool,
) -> bool {
    child.plugin_id.is_empty()
        || child.kind == -1
            && child.payload.bytes().is_some()
            && (child.plugin_id.parse()).is_ok_and(|plugin| approved(plugin, kind))
}

fn unapproved() -> SessionError {
    SessionError::InvalidEdit(
        "device grouping needs project edit permission for every affected plug-in",
    )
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

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use ndms_media::Audio;
    use ndms_project::{PreparedAudio, ProjectDocument};
    use ndms_racks::RackReadBudget;
    use serde_json::{Value, json};

    use super::*;
    use crate::{Command, EditPreview};

    fn project(document: ProjectDocument, track: Value) -> ProjectSession {
        ProjectSession::new(
            document
                .with_manifest(json!({"formatVersion":39,"tracks":[track]}))
                .unwrap(),
        )
    }

    fn group(track: TrackId, instrument: bool, effects: (i32, i32)) -> Command {
        Command::GroupDevices {
            track: Some(track),
            midi: (-1, 0),
            instrument,
            effects,
            approved: None,
        }
    }

    fn preview(
        session: &ProjectSession,
        commands: &[Command],
        bytes: usize,
    ) -> Result<EditPreview, SessionError> {
        session.build_preview(
            session.stamp(),
            |candidate| {
                candidate.grouping_budget = Some(RackReadBudget::with_limit(bytes));
                candidate.apply_all(commands)
            },
            false,
        )
    }

    fn exhausted(result: Result<EditPreview, SessionError>) {
        assert!(matches!(
            result,
            Err(SessionError::Rack(RackError::Invalid(
                "rack read budget exceeded"
            )))
        ));
    }

    #[test]
    fn child_states_previews_and_parameters_share_one_byte_limit() {
        let (doc, state) = ProjectDocument::new()
            .with_plugin_state(b"test state")
            .unwrap();
        let mut preview_state = String::new();
        let doc = doc
            .with_replaced_plugin_state(None, b"test preview", |_, reference| {
                preview_state = reference.to_owned();
            })
            .unwrap();
        let session = project(
            doc,
            json!({"type":0,"devices":[
                {"builtinKind":4,"state":state,"params":[0.5]},
                {"builtinKind":4,"state":state,"preview":preview_state,"params":[0.25]}
            ]}),
        );
        let track = session.track_id(0).unwrap();
        let group = group(track, false, (0, 2));
        let expected = b"test state".len() * 2 + b"test preview".len() + 8;
        exhausted(preview(
            &session,
            std::slice::from_ref(&group),
            expected - 1,
        ));
        assert!(preview(&session, &[group], expected).is_ok());
        assert_eq!(
            session.document().manifest()["tracks"][0]["devices"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        assert!(!session.can_undo());
    }

    #[test]
    fn generated_state_reads_keep_charging_across_group_and_ungroup() {
        let document = ProjectDocument::new();
        let row = json!({"type":0,"devices":[{"builtinKind":4}]});
        let mut single = project(document.clone(), row.clone());
        let track = single.track_id(0).unwrap();
        single
            .group_devices(single.stamp(), Some(track), (-1, 0), false, (0, 1))
            .unwrap();
        let reference = single.document().manifest()["tracks"][0]["devices"][0]["state"]
            .as_str()
            .unwrap();
        let path = single.document().resolve_bundle_file(reference).unwrap();
        let bytes = std::fs::metadata(path).unwrap().len() as usize;
        let session = project(document, row);
        let track = session.track_id(0).unwrap();
        let group = group(track, false, (0, 1));
        let ungroup = Command::UngroupRack {
            track: Some(track),
            family: Family::Effect,
            index: 0,
            approved: None,
        };
        let once = [group.clone(), ungroup.clone()];
        let twice = [group.clone(), ungroup.clone(), group, ungroup];
        assert!(preview(&session, &once, bytes).is_ok());
        exhausted(preview(&session, &twice, bytes * 2 - 1));
        assert!(preview(&session, &twice, bytes * 2).is_ok());
        assert_eq!(
            session.document().manifest()["tracks"][0]["devices"][0]["builtinKind"],
            4
        );
        assert!(!session.can_undo());
    }

    #[test]
    fn sampler_file_and_decoded_pcm_are_bounded_before_embedding() {
        const FRAMES: usize = 17;
        let sample = PreparedAudio::stage(
            Arc::new(Audio {
                sample_rate: 48_000,
                frames: vec![[0.25; 2]; FRAMES],
            }),
            1,
        )
        .unwrap();
        let path = sample.path().to_path_buf();
        let bytes = std::fs::metadata(&path).unwrap().len() as usize;
        let document = ProjectDocument::new()
            .with_prepared_audio_asset(sample)
            .unwrap();
        let session = project(
            document,
            json!({"type":1,"instrument":{
                "kind":1,"sampler":{"sample":path}
            }}),
        );
        let track = session.track_id(0).unwrap();
        let group = group(track, true, (-1, 0));
        exhausted(preview(&session, std::slice::from_ref(&group), bytes - 1));
        exhausted(preview(
            &session,
            std::slice::from_ref(&group),
            bytes + FRAMES * 4 - 1,
        ));
        let mut session = session;
        let prepared = preview(&session, &[group], bytes + FRAMES * 4).unwrap();
        session.commit_preview(prepared).unwrap();
        let rack = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
        let state = session.rack_state(rack).unwrap();
        let sample = state.chains[0].sampler.as_ref().unwrap();
        assert_eq!(sample.samples, vec![0.25; FRAMES]);
    }
}
