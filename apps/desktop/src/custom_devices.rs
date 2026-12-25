// SPDX-License-Identifier: AGPL-3.0-only

mod bundle;
pub(crate) mod import;

use std::collections::BTreeMap;
use std::sync::Arc;

use ndms_custom::{Approval, Kind, Program, ProgramDescription, ProgramDigest, SavedState};
use ndms_engine::custom::{
    CustomPrograms, CustomSample, CustomTelemetry, DIGEST_FIELD, INSTANCE_FIELD,
};
use ndms_project::ProjectDocument;
use ndms_session::{DeviceId, DeviceKind, ProjectSession, Stamp, TrackId};
use serde_json::{Value, json};

const DISABLED_FIELD: &str = "ndmsCustomDisabled";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Device {
    pub(crate) track: TrackId,
    pub(crate) id: DeviceId,
    pub(crate) stage: DeviceKind,
}

pub(crate) enum Action {
    Inspect { stamp: Stamp, device: Device },
    Approve { stamp: Stamp, review: Arc<Review> },
    Revoke { stamp: Stamp, device: Device },
    ClearFault { stamp: Stamp, device: Device },
}

pub(crate) enum Notice {
    Inspected {
        review: Arc<Review>,
        telemetry: Option<Arc<CustomTelemetry>>,
    },
    Approved {
        device: Device,
        telemetry: Arc<CustomTelemetry>,
    },
    Revoked(Device),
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
    review: Arc<Review>,
    program: Program,
    token: Approval,
    samples: [Option<CustomSample>; 8],
    telemetry: Arc<CustomTelemetry>,
}

impl Drop for Consent {
    fn drop(&mut self) {
        self.token.revoke();
    }
}

#[derive(Default)]
pub(crate) struct Approvals(BTreeMap<DeviceId, Consent>);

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
        self.0.clear();
    }

    pub(crate) fn refresh(&mut self, session: &ProjectSession) {
        self.0.retain(|_, grant| grant.review.matches(session));
    }

    pub(crate) fn apply(
        &mut self,
        session: &ProjectSession,
        action: Action,
    ) -> Result<Notice, String> {
        let stamp = match &action {
            Action::Inspect { stamp, .. }
            | Action::Approve { stamp, .. }
            | Action::Revoke { stamp, .. }
            | Action::ClearFault { stamp, .. } => *stamp,
        };
        if stamp != session.stamp() {
            return Err("The project changed. Open the current device before continuing.".into());
        }
        match action {
            Action::Inspect { device, .. } => {
                let review = Review::read(session, device)?;
                let telemetry = self
                    .0
                    .get(&device.id)
                    .filter(|grant| grant.review.identity == review.identity)
                    .map(|grant| Arc::clone(&grant.telemetry));
                Ok(Notice::Inspected { review, telemetry })
            }
            Action::Approve { review, .. } => {
                if !review.matches(session) {
                    return Err(
                        "The source or saved inputs changed. Review the current version.".into(),
                    );
                }
                let description = review.validation.as_ref().map_err(Clone::clone)?;
                if self.0.len() >= 512 && !self.0.contains_key(&review.device.id) {
                    return Err("This project has reached its active custom device limit.".into());
                }
                let samples = bundle::samples(session.document(), &review.samples)?;
                let token = Approval::for_reviewed_digest(description.digest);
                let program = Program::load(&review.bytes, Some(token.clone()))
                    .map_err(|error| error.to_string())?;
                let device = review.device;
                let telemetry = Arc::new(CustomTelemetry::default());
                self.0.insert(
                    device.id,
                    Consent {
                        review,
                        program,
                        token,
                        samples,
                        telemetry: telemetry.clone(),
                    },
                );
                Ok(Notice::Approved { device, telemetry })
            }
            Action::Revoke { device, .. } => {
                if self.0.remove(&device.id).is_some() {
                    Ok(Notice::Revoked(device))
                } else {
                    Ok(Notice::Inactive)
                }
            }
            Action::ClearFault { device, .. } => {
                let grant = self
                    .0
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

    pub(crate) fn plan(&self, session: &ProjectSession) -> Result<Plan, String> {
        let mut plan = Plan {
            needed: contains_custom(session.document()),
            ..Plan::default()
        };
        if !plan.needed {
            return Ok(plan);
        }
        for (index, grant) in self.0.values().enumerate() {
            let Some(stored) = grant.review.current_version(session) else {
                continue;
            };
            let Some((row, _)) = resolve(session, grant.review.device) else {
                continue;
            };
            let instance = index as u64 + 1;
            plan.programs
                .register(
                    instance,
                    grant.program.clone(),
                    grant.samples.clone(),
                    grant.telemetry.clone(),
                )
                .map_err(|error| error.to_string())?;
            let state = SavedState::from_parts(
                *grant.program.source_fingerprint(),
                stored.state.values().to_vec(),
                stored.state.sample_fingerprints().copied(),
            )
            .map_err(|error| error.to_string())?;
            plan.binding.insert(
                row,
                Binding {
                    instance,
                    digest: grant.program.digest(),
                    state: state.to_bytes(),
                },
            );
        }
        Ok(plan)
    }
}

impl Plan {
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
    fn read(session: &ProjectSession, device: Device) -> Result<Arc<Self>, String> {
        let (_, row) = resolve(session, device).ok_or("This custom device was replaced.")?;
        let stored = bundle::read(session.document(), row)?;
        let (source, slots) = bundle::unpack(stored.source);
        let expected = kind(device.stage, row).expect("resolved custom kind");
        let mut bytes = Vec::new();
        let validation = ndms_custom::compiler::compile_with_slots(&source, &slots)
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
        Ok(Arc::new(Self {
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
        }))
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
