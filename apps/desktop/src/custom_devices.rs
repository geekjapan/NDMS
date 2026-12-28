// SPDX-License-Identifier: AGPL-3.0-only

mod bundle;
pub(crate) mod import;
mod package;
mod remembered;
mod review_targets;
mod source_share;
pub(crate) use review_targets::{ReviewLocation, ReviewTarget};
pub(crate) use source_share::ReviewedAudioSource;

use std::collections::BTreeMap;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::Arc;

use ndms_custom::{Approval, Kind, Program, ProgramDescription, ProgramDigest, SavedState};
use ndms_engine::custom::{
    CustomPrograms, CustomSample, CustomTelemetry, DIGEST_FIELD, INSTANCE_FIELD,
};
use ndms_project::ProjectDocument;
use ndms_session::{DeviceId, DeviceKind, ProjectSession, Stamp, TrackId};
use serde_json::{Value, json};

use self::remembered::{Key, Remembered};

const MAX_APPROVALS: usize = 512;
const DISABLED_FIELD: &str = "ndmsCustomDisabled";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Device {
    pub(crate) track: TrackId,
    pub(crate) id: DeviceId,
    pub(crate) stage: DeviceKind,
}

impl Hash for Device {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.id.hash(state);
    }
}

pub(crate) enum Action {
    Inspect {
        stamp: Stamp,
        device: Device,
    },
    Export {
        stamp: Stamp,
        device: Device,
        path: PathBuf,
        reviewed: Option<Arc<Review>>,
    },
    Approve {
        stamp: Stamp,
        review: Arc<Review>,
    },
    Remember {
        stamp: Stamp,
        review: Arc<Review>,
    },
    Revoke {
        stamp: Stamp,
        device: Device,
    },
    ClearFault {
        stamp: Stamp,
        device: Device,
    },
}

pub(crate) enum Notice {
    Inspected {
        review: Arc<Review>,
        telemetry: Option<Arc<CustomTelemetry>>,
        remembered: bool,
    },
    Approved {
        device: Device,
        telemetry: Arc<CustomTelemetry>,
        remembered: bool,
    },
    Revoked(Device),
    Exported(Device),
    Forgotten,
    Inactive,
    FaultCleared,
}

pub(crate) struct Review {
    pub(crate) device: Device,
    pub(crate) source: String,
    pub(crate) validation: Result<ProgramDescription, String>,
    pub(crate) samples: [[u8; 32]; 8],
    generation: u64,
    identity: BundleIdentity,
    bytes: Vec<u8>,
    state: SavedState,
    inline_values: [Option<f64>; 64],
}

#[derive(PartialEq, Eq)]
struct BundleIdentity {
    program: [u8; 32],
    source: ProgramDigest,
    samples: Option<[[u8; 32]; 8]>,
}

struct Consent {
    key: Key,
    review: Arc<Review>,
    program: Program,
    token: Approval,
    samples: [Option<CustomSample>; 8],
    source_lease: Arc<()>,
    source_stamp: Stamp,
    telemetry: Arc<CustomTelemetry>,
}

impl Drop for Consent {
    fn drop(&mut self) {
        self.token.revoke();
    }
}

#[derive(Default)]
pub(crate) struct Approvals {
    active: BTreeMap<DeviceId, Consent>,
    remembered: Remembered,
    review_targets: Option<(Stamp, Vec<ReviewTarget>)>,
}

#[derive(Clone, Default)]
pub(crate) struct Plan {
    needed: bool,
    programs: CustomPrograms,
    binding: BTreeMap<Row, Binding>,
}

#[derive(Clone)]
struct Binding {
    instance: u64,
    digest: ProgramDigest,
    state: Vec<u8>,
}

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
struct Row {
    track: usize,
    stage: u8,
    slot: usize,
}

pub(crate) fn kind(stage: DeviceKind, value: &Value) -> Option<Kind> {
    match stage {
        DeviceKind::Audio if value["builtinKind"].as_i64() == Some(28) => Some(Kind::Audio),
        DeviceKind::Midi if value["kind"].as_i64() == Some(7) => Some(Kind::Midi),
        DeviceKind::Instrument if value["kind"].as_i64() == Some(20) => Some(Kind::Instrument),
        _ => None,
    }
}

impl Approvals {
    pub(crate) fn clear(&mut self) {
        self.active.clear();
    }

    pub(crate) fn load(&mut self, storage: Option<&dyn eframe::Storage>) {
        self.remembered = Remembered::load(storage);
    }

    pub(crate) fn save(&mut self, storage: &mut dyn eframe::Storage) -> bool {
        self.remembered.save(storage)
    }

    pub(crate) fn has_remembered(&self) -> bool {
        !self.remembered.keys.is_empty()
    }

    pub(crate) fn forget_remembered(&mut self) -> bool {
        if !self.has_remembered() {
            return false;
        }
        let before = self.active.len();
        self.active
            .retain(|_, grant| !self.remembered.keys.contains(&grant.key));
        self.remembered.keys.clear();
        self.remembered.changed = true;
        self.active.len() != before
    }

    pub(crate) fn restore(&mut self, session: &ProjectSession) {
        if !self.has_remembered() {
            return;
        }
        let Some(tracks) = session.document().manifest()["tracks"].as_array() else {
            return;
        };
        for (index, node) in tracks.iter().enumerate() {
            let Some(track) = session.track_id(index) else {
                continue;
            };
            for (stage, rows) in [
                (
                    DeviceKind::Audio,
                    node["devices"].as_array().map_or(&[][..], Vec::as_slice),
                ),
                (
                    DeviceKind::Midi,
                    node["midiEffects"]
                        .as_array()
                        .map_or(&[][..], Vec::as_slice),
                ),
                (
                    DeviceKind::Instrument,
                    std::slice::from_ref(&node["instrument"]),
                ),
            ] {
                for (slot, row) in rows.iter().enumerate() {
                    if self.active.len() == MAX_APPROVALS {
                        return;
                    }
                    if let (Some(kind), Some(id)) =
                        (kind(stage, row), session.device_id(track, stage, slot))
                        && let Ok(stored) = bundle::read(session.document(), row)
                    {
                        let binding = Key::binding(kind, &stored.identity);
                        let start = Key {
                            binding,
                            program: [0; 32],
                        };
                        if self
                            .remembered
                            .keys
                            .range(start..)
                            .next()
                            .is_some_and(|key| key.binding == binding)
                        {
                            let device = Device { track, id, stage };
                            let review = Review::from_bundle(session, device, row, stored, kind);
                            if let Ok(key) = review.key()
                                && self.remembered.keys.contains(&key)
                            {
                                let _ = self.activate(session, review, key);
                            }
                        }
                    }
                }
            }
        }
    }

    pub(crate) fn refresh(&mut self, session: &ProjectSession) {
        self.active.retain(|_, grant| {
            if !grant.review.matches(session) {
                return false;
            }
            if grant.source_stamp != session.stamp() {
                grant.source_stamp = session.stamp();
                grant.source_lease = Arc::new(());
            }
            true
        });
    }

    pub(crate) fn apply(
        &mut self,
        session: &ProjectSession,
        action: Action,
    ) -> Result<Notice, String> {
        let stamp = match &action {
            Action::Inspect { stamp, .. }
            | Action::Export { stamp, .. }
            | Action::Approve { stamp, .. }
            | Action::Remember { stamp, .. }
            | Action::Revoke { stamp, .. }
            | Action::ClearFault { stamp, .. } => *stamp,
        };
        if stamp != session.stamp() {
            return Err("The project changed. Open the current device before continuing.".into());
        }
        let remember = matches!(action, Action::Remember { .. });
        match action {
            Action::Inspect { device, .. } => {
                let review = Review::read(session, device)?;
                let telemetry = self
                    .active
                    .get(&device.id)
                    .filter(|grant| grant.review.identity == review.identity)
                    .map(|grant| Arc::clone(&grant.telemetry));
                let remembered = review
                    .key()
                    .is_ok_and(|key| self.remembered.keys.contains(&key));
                Ok(Notice::Inspected {
                    review,
                    telemetry,
                    remembered,
                })
            }
            Action::Export {
                device,
                path,
                reviewed,
                ..
            } => {
                if !resolve(session, device).is_some_and(|(_, row)| row["pluginId"].is_null()) {
                    return Err("This custom device was replaced.".into());
                }
                let review = Review::read(session, device)?;
                if reviewed
                    .is_some_and(|old| old.device != device || old.identity != review.identity)
                {
                    return Err(
                        "The saved inputs changed. Inspect the current device before exporting."
                            .into(),
                    );
                }
                package::write(&path, session.document(), &review)?;
                Ok(Notice::Exported(device))
            }
            Action::Approve { review, .. } | Action::Remember { review, .. } => {
                if !review.matches(session) {
                    return Err(
                        "The source or saved inputs changed. Review the current version.".into(),
                    );
                }
                let key = review.key()?;
                if remember {
                    if !self.remembered.available {
                        return Err("Local app storage is unavailable. You can approve for this open project.".into());
                    }
                    if self.remembered.keys.len() == MAX_APPROVALS
                        && !self.remembered.keys.contains(&key)
                    {
                        return Err("The local Custom DSP approval limit has been reached.".into());
                    }
                }
                let device = review.device;
                let telemetry = self.activate(session, review, key)?;
                if remember {
                    self.remembered.changed |= self.remembered.keys.insert(key);
                }
                Ok(Notice::Approved {
                    device,
                    telemetry,
                    remembered: self.remembered.keys.contains(&key),
                })
            }
            Action::Revoke { device, .. } => {
                let active = self.active.remove(&device.id);
                let current_key = self
                    .has_remembered()
                    .then(|| {
                        Review::read(session, device)
                            .and_then(|review| review.key())
                            .ok()
                    })
                    .flatten();
                let mut revoked = active.is_some();
                for key in active
                    .as_ref()
                    .map(|grant| grant.key)
                    .into_iter()
                    .chain(current_key)
                {
                    if self.remembered.keys.remove(&key) {
                        self.remembered.changed = true;
                        self.active.retain(|_, grant| grant.key != key);
                        revoked = true;
                    }
                }
                if revoked {
                    Ok(Notice::Revoked(device))
                } else {
                    Ok(Notice::Inactive)
                }
            }
            Action::ClearFault { device, .. } => {
                let grant = self
                    .active
                    .get(&device.id)
                    .ok_or("Approve the reviewed program first.")?;
                if !grant.review.matches(session) {
                    return Err("The saved version changed. Inspect the current device.".into());
                }
                grant.telemetry.request_clear();
                Ok(Notice::FaultCleared)
            }
        }
    }

    fn activate(
        &mut self,
        session: &ProjectSession,
        review: Arc<Review>,
        key: Key,
    ) -> Result<Arc<CustomTelemetry>, String> {
        if self.active.len() == MAX_APPROVALS && !self.active.contains_key(&review.device.id) {
            return Err("This project has reached its active custom device limit.".into());
        }
        let samples = bundle::samples(session.document(), &review.samples)?;
        let token = Approval::for_reviewed_digest(ProgramDigest::from_bytes(key.program));
        let program =
            Program::load(&review.bytes, Some(token.clone())).map_err(|error| error.to_string())?;
        let telemetry = Arc::new(CustomTelemetry::default());
        self.active.insert(
            review.device.id,
            Consent {
                key,
                review,
                program,
                token,
                samples,
                source_lease: Arc::new(()),
                source_stamp: session.stamp(),
                telemetry: telemetry.clone(),
            },
        );
        Ok(telemetry)
    }

    pub(crate) fn unapproved(&mut self, session: &ProjectSession) -> Vec<&ReviewTarget> {
        let stamp = session.stamp();
        if self
            .review_targets
            .as_ref()
            .is_none_or(|(cached, _)| *cached != stamp)
        {
            self.review_targets = Some((stamp, review_targets::collect(session)));
        }
        self.review_targets
            .iter()
            .flat_map(|(_, targets)| targets)
            .filter(|target| {
                let ReviewLocation::Track(device) = target.location else {
                    return true;
                };
                !self.active.get(&device.id).is_some_and(|grant| {
                    grant.review.device == device && grant.source_stamp == stamp
                })
            })
            .collect()
    }

    pub(crate) fn plan(&self, session: &ProjectSession) -> Result<Plan, String> {
        self.prepare_plan(session)(session.document())
    }

    pub(crate) fn prepare_plan(
        &self,
        session: &ProjectSession,
    ) -> impl FnOnce(&ProjectDocument) -> Result<Plan, String> + use<> {
        let generation = session.stamp().generation;
        let grants: Vec<_> = self
            .active
            .values()
            .enumerate()
            .filter_map(|(index, grant)| {
                if grant.review.generation != generation {
                    return None;
                }
                let (row, _) = resolve(session, grant.review.device)?;
                Some((
                    index as u64 + 1,
                    row,
                    grant.review.clone(),
                    grant.program.clone(),
                    grant.samples.clone(),
                    grant.telemetry.clone(),
                ))
            })
            .collect();
        move |document| {
            let mut plan = Plan {
                needed: contains_custom(document),
                ..Plan::default()
            };
            for (instance, row, review, program, samples, telemetry) in grants {
                let node = &document.manifest()["tracks"][row.track];
                let device = match review.device.stage {
                    DeviceKind::Audio => &node["devices"][row.slot],
                    DeviceKind::Midi => &node["midiEffects"][row.slot],
                    DeviceKind::Instrument => &node["instrument"],
                };
                let Ok(stored) = bundle::read(document, device) else {
                    continue;
                };
                if stored.identity != review.identity {
                    continue;
                }
                let state = SavedState::from_parts(
                    *program.source_fingerprint(),
                    stored.state.values().to_vec(),
                    stored.state.sample_fingerprints().copied(),
                )
                .map_err(|error| error.to_string())?;
                plan.binding.insert(
                    row,
                    Binding {
                        instance,
                        digest: program.digest(),
                        state: state.to_bytes(),
                    },
                );
                plan.programs
                    .register(instance, program, samples, telemetry)
                    .map_err(|error| error.to_string())?;
            }
            Ok(plan)
        }
    }
}

impl Plan {
    pub(crate) fn has_unapproved_track_device(&self, track: usize, node: &Value) -> bool {
        [DeviceKind::Audio, DeviceKind::Midi, DeviceKind::Instrument]
            .into_iter()
            .enumerate()
            .any(|(stage, device_kind)| {
                crate::devices_editor::stage_values(node, device_kind)
                    .iter()
                    .enumerate()
                    .any(|(slot, device)| {
                        device["bypassed"] != true
                            && kind(device_kind, device).is_some()
                            && !self.binding.contains_key(&Row {
                                track,
                                stage: stage as u8,
                                slot,
                            })
                    })
            })
    }

    pub(crate) fn needed(&self) -> bool {
        self.needed
    }

    pub(crate) fn prepare_document(
        &self,
        original: &ProjectDocument,
    ) -> Result<ProjectDocument, String> {
        if !self.needed {
            return Ok(original.clone());
        }
        let mut doc = original.clone();
        let mut staged = BTreeMap::new();
        for (row, binding) in &self.binding {
            let (next, state) = doc
                .with_plugin_state(&binding.state)
                .map_err(|error| error.to_string())?;
            doc = next;
            staged.insert(*row, state);
        }
        let mut manifest = doc.manifest().clone();
        visit(&mut manifest, |position, row| {
            let object = row.as_object_mut().expect("custom rows are objects");
            object.remove(INSTANCE_FIELD);
            object.remove(DIGEST_FIELD);
            object.insert(DISABLED_FIELD.into(), json!(true));
            if let Some((binding, state)) =
                position.and_then(|pos| self.binding.get(&pos).zip(staged.get(&pos)))
            {
                object.insert(INSTANCE_FIELD.into(), json!(binding.instance));
                object.insert(DIGEST_FIELD.into(), json!(binding.digest.to_string()));
                object.insert("state".into(), json!(state));
                object.remove(DISABLED_FIELD);
            }
        });
        doc.with_manifest(manifest)
            .map_err(|error| error.to_string())
    }

    pub(crate) fn programs(&self) -> &CustomPrograms {
        &self.programs
    }
}

impl Review {
    pub(crate) fn read(session: &ProjectSession, device: Device) -> Result<Arc<Self>, String> {
        let (_, row) = resolve(session, device).ok_or("This custom device was replaced.")?;
        let stored = bundle::read(session.document(), row)?;
        let expected = kind(device.stage, row).expect("resolved custom kind");
        Ok(Self::from_bundle(session, device, row, stored, expected))
    }

    fn from_bundle(
        session: &ProjectSession,
        device: Device,
        row: &Value,
        stored: bundle::Stored,
        expected: Kind,
    ) -> Arc<Self> {
        let (source, slots) = bundle::unpack(stored.source);
        let mut bytes = Vec::new();
        let validation = ndms_session::device_patch::compile(&source, &slots)
            .map_err(|error| error.to_string())
            .and_then(|compiled| {
                let metadata =
                    ndms_custom::inspect_bytes(&compiled).map_err(|error| error.to_string())?;
                if metadata.kind != expected {
                    return Err(format!(
                        "This device needs a {expected:?} program. The source declares {:?}.",
                        metadata.kind
                    ));
                }
                if expected != Kind::Instrument && stored.state.sample_fingerprints().is_some() {
                    return Err("Only a custom instrument can bind samples.".into());
                }
                bytes = compiled;
                Ok(metadata)
            });
        let samples = stored
            .state
            .sample_fingerprints()
            .copied()
            .unwrap_or_default();
        Arc::new(Self {
            device,
            source,
            validation,
            samples,
            generation: session.stamp().generation,
            identity: stored.identity,
            bytes,
            state: stored.state,
            inline_values: std::array::from_fn(|slot| {
                row["params"]
                    .get(slot)
                    .and_then(Value::as_f64)
                    .filter(|value| (*value as f32).is_finite())
                    .map(|value| value.clamp(0.0, 1.0))
            }),
        })
    }

    fn key(&self) -> Result<Key, String> {
        let description = self.validation.as_ref().map_err(Clone::clone)?;
        Ok(Key {
            binding: Key::binding(description.kind, &self.identity),
            program: *description.digest.as_bytes(),
        })
    }

    pub(crate) fn normalized(&self, parameter: &ndms_custom::Parameter) -> f64 {
        if let Some(value) = self.inline_values[usize::from(parameter.slot)] {
            return value;
        }
        self.state
            .values()
            .iter()
            .find(|(id, _)| *id == parameter.id)
            .map_or_else(
                || parameter.normalized(parameter.default),
                |(_, value)| f64::from(*value),
            )
    }

    fn matches(&self, session: &ProjectSession) -> bool {
        self.current_version(session).is_some()
    }

    fn current_version(&self, session: &ProjectSession) -> Option<bundle::Stored> {
        if self.generation != session.stamp().generation {
            return None;
        }
        resolve(session, self.device)
            .and_then(|(_, row)| bundle::read(session.document(), row).ok())
            .filter(|stored| stored.identity == self.identity)
    }
}

fn resolve(session: &ProjectSession, device: Device) -> Option<(Row, &Value)> {
    let track = session.track_index(device.track)?;
    let node = &session.document().manifest()["tracks"][track];
    let (stage, values) = match device.stage {
        DeviceKind::Audio => (0, node["devices"].as_array()?.as_slice()),
        DeviceKind::Midi => (1, node["midiEffects"].as_array()?.as_slice()),
        DeviceKind::Instrument => (2, std::slice::from_ref(&node["instrument"])),
    };
    let (slot, row) = values.iter().enumerate().find(|(slot, row)| {
        session.device_id(device.track, device.stage, *slot) == Some(device.id)
            && kind(device.stage, row).is_some()
    })?;
    Some((Row { track, stage, slot }, row))
}

fn visit(manifest: &mut Value, mut emit: impl FnMut(Option<Row>, &mut Value)) {
    if let Some(tracks) = manifest.get_mut("tracks").and_then(Value::as_array_mut) {
        for (track, node) in tracks.iter_mut().enumerate() {
            for (stage, field, device_kind) in [
                (0, "devices", DeviceKind::Audio),
                (1, "midiEffects", DeviceKind::Midi),
            ] {
                if let Some(rows) = node.get_mut(field).and_then(Value::as_array_mut) {
                    for (slot, row) in rows.iter_mut().enumerate() {
                        if kind(device_kind, row).is_some() {
                            emit(Some(Row { track, stage, slot }), row);
                        }
                    }
                }
            }
            if let Some(row) = node.get_mut("instrument")
                && kind(DeviceKind::Instrument, row).is_some()
            {
                emit(
                    Some(Row {
                        track,
                        stage: 2,
                        slot: 0,
                    }),
                    row,
                );
            }
        }
    }
    if let Some(rows) = manifest
        .pointer_mut("/master/devices")
        .and_then(Value::as_array_mut)
    {
        for row in rows {
            if kind(DeviceKind::Audio, row).is_some() {
                emit(None, row);
            }
        }
    }
}

pub(crate) fn prepare_inactive(document: &ProjectDocument) -> Result<ProjectDocument, String> {
    Plan {
        needed: contains_custom(document),
        ..Plan::default()
    }
    .prepare_document(document)
}

fn contains_custom(document: &ProjectDocument) -> bool {
    let manifest = document.manifest();
    let has = |contents: &Value, stage| {
        contents
            .as_array()
            .is_some_and(|devices| devices.iter().any(|device| kind(stage, device).is_some()))
    };
    has(&manifest["master"]["devices"], DeviceKind::Audio)
        || manifest["tracks"].as_array().is_some_and(|tracks| {
            tracks.iter().any(|track| {
                has(&track["devices"], DeviceKind::Audio)
                    || has(&track["midiEffects"], DeviceKind::Midi)
                    || kind(DeviceKind::Instrument, &track["instrument"]).is_some()
            })
        })
}

#[cfg(test)]
mod tests;
