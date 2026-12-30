// SPDX-License-Identifier: AGPL-3.0-only

mod bundle;
mod controller;
pub(crate) use controller::{RACK_TARGET, rack_key, rack_lane};
mod diagnostics;
pub(crate) mod export;
pub(crate) use bundle::{MISSING_SOURCE, SOURCE_LIMIT, open_regular, read_bounded};
pub(crate) use diagnostics::fault_status;
pub(crate) mod added;
pub(crate) mod import;
pub(crate) mod library;
mod package;
mod remembered;
mod replacement;
mod review_targets;
mod source_share;
pub(crate) mod starter;
pub(crate) use replacement::{ApprovedReplacement, ReplacementReview, source_edit};
pub(crate) use review_targets::{
    RackOwner, ReviewLocation, ReviewLocation as Target, ReviewTarget, rack_controls,
};
pub(crate) use source_share::ReviewedAudioSource;

use std::collections::{BTreeMap, BTreeSet};
use std::hash::{Hash, Hasher};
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

impl From<Device> for Target {
    fn from(device: Device) -> Self {
        Self::Track(device)
    }
}

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
enum GrantKey {
    Track(DeviceId),
    Master(usize),
    RackTrack(DeviceId, ndms_racks::HostedEffectAddress),
    RackMaster(usize, ndms_racks::HostedEffectAddress),
}

impl Target {
    fn key(self) -> GrantKey {
        match self {
            Self::Track(device) => GrantKey::Track(device.id),
            Self::Master(slot) => GrantKey::Master(slot),
            Self::Rack { owner, .. } => {
                let path = self.rack_address().unwrap();
                match owner {
                    RackOwner::Track(device) => GrantKey::RackTrack(device.id, path),
                    RackOwner::Master(slot) => GrantKey::RackMaster(slot, path),
                }
            }
        }
    }
}

pub(crate) type SampleSlots = Arc<[(u8, Vec<u8>)]>;

pub(crate) enum Action {
    Inspect {
        stamp: Stamp,
        device: Target,
    },
    LoadSample {
        stamp: Stamp,
        device: Device,
        slot: u8,
        source: crate::browser::AudioDrop,
    },
    ClearSample {
        stamp: Stamp,
        device: Device,
        slot: u8,
    },
    Export {
        stamp: Stamp,
        device: Device,
        path: export::Destination,
        reviewed: Option<Arc<Review>>,
    },
    Library {
        stamp: Stamp,
        device: Device,
        review: Arc<Review>,
        expected: Option<Arc<library::Entry>>,
        intent: library::Card,
    },
    Approve {
        stamp: Stamp,
        review: Arc<Review>,
    },
    Remember {
        stamp: Stamp,
        review: Arc<Review>,
    },
    ReviewReplacement {
        stamp: Stamp,
        device: Device,
        source: String,
        samples: Option<SampleSlots>,
    },
    ApplyReviewed(Box<ReplacementReview>),
    ApplyCard {
        stamp: Stamp,
        device: Device,
        source: String,
    },
    Revoke {
        stamp: Stamp,
        device: Target,
    },
    ClearFault {
        stamp: Stamp,
        device: Target,
    },
}

pub(crate) enum Notice {
    Inspected {
        review: Arc<Review>,
        telemetry: Option<Arc<CustomTelemetry>>,
        remembered: bool,
        library: library::CardLibrary,
    },
    LibrarySaved(Device, library::CardLibrary),
    LibraryUsed(Device),
    Approved {
        device: Target,
        telemetry: Arc<CustomTelemetry>,
        remembered: bool,
    },
    ReplacementReviewed(Box<ReplacementReview>),
    ReplacementQueued(Target),
    ReplacementApplied {
        live: bool,
        stamp: Stamp,
        review: Arc<Review>,
        telemetry: Arc<CustomTelemetry>,
        remembered: bool,
        library: library::CardLibrary,
    },
    Revoked(Target),
    Exported(Device),
    Forgotten,
    Inactive,
    FaultCleared,
}

pub(crate) struct Review {
    pub(crate) target: Target,
    pub(crate) source: String,
    pub(crate) validation: Result<ProgramDescription, String>,
    pub(crate) samples: [[u8; 32]; 8],
    pub(crate) sample_labels: Vec<String>,
    pub(crate) sample_pcm_bytes: Option<usize>,
    sample_files: [bundle::SampleInfo; 8],
    generation: u64,
    rack_layout: u64,
    master_chain: Option<ProgramDigest>,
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

/// Whether `after` differs from `before` only in its `"card"` faceplate layout.
fn same_dsp_except_card(before: &str, after: &str, kind: Kind) -> bool {
    let Ok(mut after_doc) = serde_json::from_str::<Value>(after) else {
        return false;
    };
    let wrapped;
    let before_str = if ndms_session::device_patch::DevicePatch::looks_like(before) {
        before
    } else {
        let Ok(next) = ndms_session::device_patch::faceplate::write(before, kind, json!({})) else {
            return false;
        };
        wrapped = next;
        &wrapped
    };
    let Ok(mut before_doc) = serde_json::from_str::<Value>(before_str) else {
        return false;
    };
    let (Some(before_obj), Some(after_obj)) =
        (before_doc.as_object_mut(), after_doc.as_object_mut())
    else {
        return false;
    };
    before_obj.remove("card");
    after_obj.remove("card");
    before_obj == after_obj
}

/// An edit that the user makes on an approved device in this app.
#[derive(Clone, Copy)]
pub(crate) enum OwnEdit {
    Samples,
    Rename,
    Card,
}

struct Consent {
    instance: u64,
    key: Key,
    /// The versions of this device that the approval covers: the reviewed one and those
    /// that an [`OwnEdit`] made from it. Undo and redo move between them.
    covered: BTreeSet<Key>,
    /// The revision at which an own edit may bring back a sample that was silent.
    reloads: Option<Stamp>,
    review: Arc<Review>,
    program: Program,
    token: Option<Approval>,
    outgoing_tail: Option<Approval>,
    samples: [Option<CustomSample>; 8],
    source_lease: Arc<()>,
    source_stamp: Stamp,
    deferred_live_audio: bool,
    telemetry: Arc<CustomTelemetry>,
}

impl Drop for Consent {
    fn drop(&mut self) {
        if let Some(token) = &self.token {
            token.revoke();
        }
        self.revoke_tail();
    }
}

impl Consent {
    fn build(
        document: &ProjectDocument,
        stamp: Stamp,
        instance: u64,
        review: Arc<Review>,
        key: Key,
        loaded: &[Option<CustomSample>],
    ) -> Result<Self, String> {
        let samples = bundle::samples(document, &review, loaded)?;
        let token = Approval::for_reviewed_digest(ProgramDigest::from_bytes(key.program));
        let program =
            Program::load(&review.bytes, Some(token.clone())).map_err(|error| error.to_string())?;
        let mut consent = Self {
            instance,
            key,
            covered: BTreeSet::from([key]),
            reloads: None,
            review,
            program,
            token: Some(token),
            outgoing_tail: None,
            samples,
            source_lease: Arc::new(()),
            source_stamp: stamp,
            deferred_live_audio: false,
            telemetry: Arc::default(),
        };
        let silent = consent.silent_samples().fold(0, |slots, i| slots | 1 << i);
        consent.telemetry = Arc::new(CustomTelemetry::with_silent_samples(silent));
        Ok(consent)
    }

    /// Leave what [`Approvals::refresh`] needs to approve another covered version.
    fn lapse(&mut self) -> (Target, BTreeSet<Key>, [Option<CustomSample>; 8]) {
        let covered = std::mem::take(&mut self.covered);
        (
            self.review.target,
            covered,
            std::mem::take(&mut self.samples),
        )
    }

    fn silent_samples(&self) -> impl Iterator<Item = usize> + '_ {
        (0..self.samples.len())
            .filter(|&i| self.review.samples[i] != [0; 32] && self.samples[i].is_none())
    }

    /// A grant retains its verified PCM if a file disappears. A slot that is silent needs
    /// verification and loading once its file returns, although its fingerprint is the same.
    fn needs_sample_reload(&self, now: impl Fn(usize) -> bundle::SampleInfo) -> bool {
        self.silent_samples().any(|i| {
            let now = now(i);
            matches!(now, bundle::SampleInfo::Audio { .. }) && now != self.review.sample_files[i]
        })
    }

    fn revoke_tail(&mut self) {
        if let Some(token) = self.outgoing_tail.take() {
            token.revoke();
        }
    }
}

#[derive(Default)]
pub(crate) struct Reviews<'a> {
    pub(crate) pending: Vec<&'a ReviewTarget>,
    pub(crate) approved_racks: Vec<&'a ReviewTarget>,
    pub(crate) approved_master: Vec<&'a ReviewTarget>,
}

#[derive(Default)]
pub(crate) struct Approvals {
    active: BTreeMap<GrantKey, Consent>,
    next_instance: u64,
    remembered: Remembered,
    /// Devices that the user added here with content that needs no other review.
    added: BTreeMap<(u64, DeviceId), added::Known>,
    expected: Option<(Stamp, Vec<(added::Place, added::Known)>)>,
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
    master_review: Option<Arc<Review>>,
}

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
enum Row {
    Track {
        track: usize,
        stage: u8,
        slot: usize,
    },
    Master(usize),
}

impl Row {
    fn get(self, manifest: &Value) -> &Value {
        match self {
            Self::Track {
                track,
                stage: 0,
                slot,
            } => &manifest["tracks"][track]["devices"][slot],
            Self::Track {
                track,
                stage: 1,
                slot,
            } => &manifest["tracks"][track]["midiEffects"][slot],
            Self::Track { track, .. } => &manifest["tracks"][track]["instrument"],
            Self::Master(slot) => &manifest["master"]["devices"][slot],
        }
    }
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
        self.added.clear();
        self.expected = None;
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
        self.active.retain(|target, grant| {
            !matches!(target, GrantKey::Track(_)) || !self.remembered.keys.contains(&grant.key)
        });
        for grant in self.active.values_mut() {
            grant.revoke_tail();
        }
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
                        && !self.active.contains_key(&GrantKey::Track(id))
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
                            let review = Review::from_bundle(
                                session,
                                session.document(),
                                device.into(),
                                row,
                                stored,
                                kind,
                            );
                            if let Ok(key) = review.key()
                                && self.remembered.keys.contains(&key)
                            {
                                // A damaged sample needs the user again after a restart.
                                if self.activate(session, review, key, &[]).is_ok()
                                    && self.active[&GrantKey::Track(id)].silent_samples().any(|i| {
                                        let review = &self.active[&GrantKey::Track(id)].review;
                                        review.sample_files[i] != bundle::SampleInfo::Missing
                                    })
                                {
                                    self.active.remove(&GrantKey::Track(id));
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    pub(crate) fn refresh(&mut self, session: &ProjectSession) {
        let now = session.stamp();
        let mut lapsed = Vec::new();
        self.active.retain(|_, grant| {
            if !grant.review.matches(session) {
                if grant.covered.len() > 1 && grant.review.generation == now.generation {
                    lapsed.push(grant.lapse());
                }
                return false;
            }
            if grant.source_stamp != now {
                if grant.needs_sample_reload(|i| {
                    bundle::sample_info(session.document(), grant.review.samples[i])
                }) {
                    if grant.reloads.is_some_and(|stamp| {
                        stamp.generation == now.generation && stamp.revision + 1 == now.revision
                    }) {
                        lapsed.push(grant.lapse());
                    }
                    return false;
                }
                grant.revoke_tail();
                grant.source_stamp = now;
                grant.source_lease = Arc::new(());
            }
            true
        });
        for (target, covered, samples) in lapsed {
            if let Ok(review) = Review::read(session, target)
                && let Ok(key) = review.key()
                && covered.contains(&key)
                && self.activate(session, review, key, &samples).is_ok()
                && let Some(grant) = self.active.get_mut(&target.key())
            {
                grant.covered = covered;
            }
        }
        self.approve_added(session);
        self.restore(session);
    }

    /// Let the approval of `device` also cover `after`, the previewed result of an edit
    /// that the user makes on it in this app. Nota trusts a source whatever its samples
    /// are, and allows the text that Save as renames (CustomDeviceService.cs:408-450,
    /// CustomDeviceService.Library.cs:69-88). The approval covers that exact version and
    /// ends with the open project. Returns the program that it now covers.
    pub(crate) fn cover_own_edit(
        &mut self,
        session: &ProjectSession,
        device: DeviceId,
        after: &ProjectDocument,
        edit: OwnEdit,
    ) -> Option<ProgramDigest> {
        let grant = self.active.get_mut(&GrantKey::Track(device))?;
        let before = &grant.review;
        if grant.source_stamp != session.stamp() || !before.matches(session) {
            return None;
        }
        let (position, _) = resolve(session, before.target)?;
        let row = position.get(after.manifest());
        let stored = bundle::read(after, row).ok()?;
        let kind = grant.program.kind();
        let review = Review::from_bundle(session, after, before.target, row, stored, kind);
        let own = match edit {
            OwnEdit::Samples => {
                review.identity.source == before.identity.source
                    && review.identity.program == before.identity.program
            }
            OwnEdit::Rename => {
                review.identity.samples == before.identity.samples
                    && library::is_renamed(&before.source, &review.source)
            }
            OwnEdit::Card => {
                review.identity.samples == before.identity.samples
                    && same_dsp_except_card(&before.source, &review.source, kind)
            }
        };
        let key = review.key().ok().filter(|_| own)?;
        grant.covered.insert(key);
        grant.reloads = Some(session.stamp());
        Some(ProgramDigest::from_bytes(key.program))
    }

    pub(crate) fn apply(
        &mut self,
        session: &ProjectSession,
        action: Action,
    ) -> Result<Notice, String> {
        let stamp = match &action {
            Action::Inspect { stamp, .. }
            | Action::Export { stamp, .. }
            | Action::LoadSample { stamp, .. }
            | Action::ClearSample { stamp, .. }
            | Action::Library { stamp, .. }
            | Action::Approve { stamp, .. }
            | Action::Remember { stamp, .. }
            | Action::ReviewReplacement { stamp, .. }
            | Action::ApplyCard { stamp, .. }
            | Action::Revoke { stamp, .. }
            | Action::ClearFault { stamp, .. } => *stamp,
            Action::ApplyReviewed(..) => {
                return Err("Apply the reviewed device through the device editor.".into());
            }
        };
        if stamp != session.stamp() {
            return Err("The project changed. Open the current device before continuing.".into());
        }
        let remember = matches!(action, Action::Remember { .. });
        match action {
            Action::Inspect { device, .. } => {
                let review = Review::read(session, device)?;
                let telemetry = self.telemetry(&review, stamp).cloned();
                let remembered = matches!(device, Target::Track(_))
                    && review
                        .key()
                        .is_ok_and(|key| self.remembered.keys.contains(&key));
                Ok(Notice::Inspected {
                    review,
                    telemetry,
                    remembered,
                    library: library::CardLibrary::default(),
                })
            }
            Action::Export { .. } => Err("Export through the device editor.".into()),
            Action::LoadSample { .. } | Action::ClearSample { .. } => {
                Err("Change the sample through the device editor.".into())
            }
            Action::Library { .. } => Err("Use the local device library.".into()),
            Action::Approve { review, .. } | Action::Remember { review, .. } => {
                if !review.matches(session) {
                    return Err(
                        "The source or saved inputs changed. Review the current version.".into(),
                    );
                }
                let key = review.key()?;
                if remember {
                    if !matches!(review.target, Target::Track(_)) {
                        return Err(
                            "Master and rack Custom DSP can only be approved for the open project."
                                .into(),
                        );
                    }
                    if !self.remembered.available {
                        return Err("Local app storage is unavailable. You can approve for this open project.".into());
                    }
                    if self.remembered.keys.len() == MAX_APPROVALS
                        && !self.remembered.keys.contains(&key)
                    {
                        return Err("The local Custom DSP approval limit has been reached.".into());
                    }
                }
                let device = review.target;
                let telemetry = self.activate(session, review, key, &[])?;
                if remember {
                    self.remembered.changed |= self.remembered.keys.insert(key);
                }
                Ok(Notice::Approved {
                    device,
                    telemetry,
                    remembered: matches!(device, Target::Track(_))
                        && self.remembered.keys.contains(&key),
                })
            }
            Action::ReviewReplacement { .. } | Action::ApplyCard { .. } => {
                Err("Review the draft through the device editor.".into())
            }
            Action::ApplyReviewed(..) => unreachable!("handled before dispatch"),
            Action::Revoke { device, .. } => {
                let active = self.active.remove(&device.key());
                self.forget_added(session, device);
                if !matches!(device, Target::Track(_)) {
                    return Ok(if active.is_some() {
                        Notice::Revoked(device)
                    } else {
                        Notice::Inactive
                    });
                }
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
                        self.active.retain(|target, grant| {
                            !matches!(target, GrantKey::Track(_)) || grant.key != key
                        });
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
                    .get(&device.key())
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
        loaded: &[Option<CustomSample>],
    ) -> Result<Arc<CustomTelemetry>, String> {
        if let Some(telemetry) = self.telemetry(&review, session.stamp()) {
            return Ok(telemetry.clone());
        }
        let instance = self.next_instance_for(review.target)?;
        let (document, stamp) = (session.document(), session.stamp());
        let consent = Consent::build(document, stamp, instance, review, key, loaded)?;
        self.next_instance = instance;
        let telemetry = consent.telemetry.clone();
        self.active.insert(consent.review.target.key(), consent);
        Ok(telemetry)
    }

    fn next_instance_for(&self, target: Target) -> Result<u64, String> {
        if self.active.len() == MAX_APPROVALS && !self.active.contains_key(&target.key()) {
            return Err("This project has reached its active custom device limit.".into());
        }
        self.next_instance
            .checked_add(1)
            .ok_or_else(|| "Custom DSP instance IDs are exhausted.".into())
    }

    pub(crate) fn reviews(&mut self, session: &ProjectSession) -> Reviews<'_> {
        let stamp = session.stamp();
        if self
            .review_targets
            .as_ref()
            .is_none_or(|(cached, _)| *cached != stamp)
        {
            self.review_targets = Some((stamp, review_targets::collect(session)));
        }
        let mut reviews = Reviews::default();
        for target in self.review_targets.iter().flat_map(|(_, targets)| targets) {
            let device = target.location;
            let approved = self
                .active
                .get(&device.key())
                .is_some_and(|grant| grant.review.target == device && grant.source_stamp == stamp);
            if !approved {
                reviews.pending.push(target);
            } else if matches!(target.location, ReviewLocation::Master(_)) {
                reviews.approved_master.push(target);
            } else if matches!(target.location, ReviewLocation::Rack { .. }) {
                reviews.approved_racks.push(target);
            }
        }
        reviews
    }

    pub(crate) fn telemetry(&self, review: &Review, stamp: Stamp) -> Option<&Arc<CustomTelemetry>> {
        let grant = self.active.get(&review.target.key())?;
        (grant.source_stamp == stamp
            && grant.review.target == review.target
            && grant.review.generation == review.generation
            && grant.review.rack_layout == review.rack_layout
            && grant.review.master_chain == review.master_chain
            && grant.review.identity == review.identity
            && !grant.needs_sample_reload(|i| review.sample_files[i]))
        .then_some(&grant.telemetry)
    }

    pub(crate) fn defer_live_audio(&mut self, target: Target) -> bool {
        if let Some(grant) = self.active.get_mut(&target.key())
            && matches!(grant.program.kind(), Kind::Audio | Kind::Midi)
            && grant.program.latency_frames() == 0
        {
            grant.deferred_live_audio = true;
            return true;
        }
        false
    }

    pub(crate) fn has_active_voices(&self) -> bool {
        self.active
            .values()
            .any(|grant| grant.telemetry.active_voices() != 0)
    }

    pub(crate) fn has_deferred_live_audio(&self) -> bool {
        self.active.values().any(|grant| grant.deferred_live_audio)
    }

    pub(crate) fn deferred_live_audio(&self) -> Vec<Arc<CustomTelemetry>> {
        self.active
            .values()
            .filter(|grant| grant.deferred_live_audio)
            .map(|grant| grant.telemetry.clone())
            .collect()
    }

    pub(crate) fn finish_live_audio(&mut self, attached: &[Arc<CustomTelemetry>]) {
        for grant in self.active.values_mut() {
            if attached
                .iter()
                .any(|entry| Arc::ptr_eq(entry, &grant.telemetry))
            {
                grant.deferred_live_audio = false;
            }
        }
    }

    pub(crate) fn reset_live_audio_deferral(&mut self) {
        for grant in self.active.values_mut() {
            grant.deferred_live_audio = false;
            grant.revoke_tail();
        }
    }

    pub(crate) fn live_plan(&self, session: &ProjectSession) -> Result<Plan, String> {
        self.prepare_selected_plan(session, false, None)(session.document())
    }

    pub(crate) fn plan(&self, session: &ProjectSession) -> Result<Plan, String> {
        self.prepare_plan(session)(session.document())
    }

    pub(crate) fn prepare_plan(
        &self,
        session: &ProjectSession,
    ) -> impl FnOnce(&ProjectDocument) -> Result<Plan, String> + use<> {
        self.prepare_selected_plan(session, true, None)
    }

    fn prepare_selected_plan(
        &self,
        session: &ProjectSession,
        include_deferred: bool,
        replacement: Option<&Consent>,
    ) -> impl FnOnce(&ProjectDocument) -> Result<Plan, String> + use<> {
        let generation = session.stamp().generation;
        let grants: Vec<_> = self
            .active
            .values()
            .filter_map(|grant| {
                let successor = replacement
                    .filter(|replacement| replacement.review.target == grant.review.target);
                let predecessor =
                    successor.map(|_| grant.token.as_ref().expect("active approval").clone());
                let grant = successor.unwrap_or(grant);
                if grant.review.generation != generation
                    || grant.review.target.layout(session) != grant.review.rack_layout
                    || (!include_deferred && grant.deferred_live_audio)
                {
                    return None;
                }
                let (row, _) = resolve(session, grant.review.target)?;
                Some((
                    grant.instance,
                    row,
                    grant.review.clone(),
                    grant.program.clone(),
                    grant.samples.clone(),
                    grant.telemetry.clone(),
                    predecessor,
                ))
            })
            .collect();
        move |document| {
            let mut plan = Plan {
                needed: contains_custom(document),
                ..Plan::default()
            };
            // Offline copies explicitly discard the wall clock. The desktop
            // test harness drives synthetic callbacks without a hardware clock.
            #[cfg(not(test))]
            plan.programs.enable_realtime_deadlines();
            for (instance, row, review, program, samples, telemetry, predecessor) in grants {
                let Some(stored) = review.stored_at(document, row) else {
                    if predecessor.is_some() {
                        return Err(
                            "The reviewed replacement could not be bound to this graph.".into()
                        );
                    }
                    continue;
                };
                if let Some(child) = review.target.rack_address() {
                    let owner = match row {
                        Row::Master(slot) => ndms_engine::EffectId {
                            node: ndms_engine::NodeId::Master,
                            slot: Some(slot),
                        },
                        Row::Track { track, stage, slot } => ndms_engine::EffectId {
                            node: ndms_engine::NodeId::Track(track),
                            slot: (stage == 0).then_some(slot),
                        },
                    };
                    plan.programs
                        .register_rack_effect(instance, owner, child, program, telemetry)
                        .map_err(|e| e.to_string())?;
                    plan.needed = true;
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
                        master_review: matches!(row, Row::Master(_)).then_some(review),
                    },
                );
                plan.programs
                    .register_verified(instance, program, samples, telemetry)
                    .map_err(|error| error.to_string())?;
                if let Some(predecessor) = predecessor {
                    plan.programs
                        .expect_predecessor(instance, &predecessor)
                        .map_err(|error| error.to_string())?;
                }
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
                            && !self.binding.contains_key(&Row::Track {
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
            if binding
                .master_review
                .as_ref()
                .is_some_and(|review| review.stored_at(original, *row).is_none())
            {
                continue;
            }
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
            if let Some((binding, state)) = self.binding.get(&position).zip(staged.get(&position)) {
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
    pub(crate) fn read(
        session: &ProjectSession,
        target: impl Into<Target>,
    ) -> Result<Arc<Self>, String> {
        let target = target.into();
        let (_, row) = resolve(session, target).ok_or("This custom device was replaced.")?;
        let child;
        let (stored, row) = if matches!(target, Target::Rack { .. }) {
            let (stored, values) = target.read_child(session.document(), row)?;
            child = values;
            (stored, &child)
        } else {
            (bundle::read(session.document(), row)?, row)
        };
        let expected = match target {
            Target::Track(device) => kind(device.stage, row).expect("resolved custom kind"),
            Target::Master(_) | Target::Rack { .. } => Kind::Audio,
        };
        Ok(Self::from_bundle(
            session,
            session.document(),
            target,
            row,
            stored,
            expected,
        ))
    }

    fn from_bundle(
        session: &ProjectSession,
        document: &ProjectDocument,
        target: Target,
        row: &Value,
        stored: bundle::Stored,
        expected: Kind,
    ) -> Arc<Self> {
        let (source, slots) = bundle::unpack(stored.source);
        let mut bytes = Vec::new();
        let validation =
            ndms_session::device_patch::compile_saved(&source, &slots, &stored.identity.program)
                .map_err(|error| error.to_string())
                .and_then(|(compiled, metadata)| {
                    if metadata.kind != expected {
                        return Err(format!(
                            "This device needs a {expected:?} program. The source declares {:?}.",
                            metadata.kind
                        ));
                    }
                    if matches!(target, Target::Rack { .. })
                        && metadata.source_fingerprint != stored.identity.program
                    {
                        return Err("The saved rack effect differs from its source.".into());
                    }
                    if expected != Kind::Instrument && stored.state.sample_fingerprints().is_some()
                    {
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
        use bundle::SampleInfo;
        let mut sample_pcm_bytes = Some(0usize);
        let mut sample_files = [SampleInfo::Empty; 8];
        let sample_labels = if expected == Kind::Instrument && validation.is_ok() {
            let info = samples.map(|fingerprint| bundle::sample_info(document, fingerprint));
            sample_pcm_bytes = info.iter().try_fold(0usize, |total, slot| match slot {
                SampleInfo::Audio { bytes, .. } => total.checked_add(*bytes),
                SampleInfo::Empty => Some(total),
                SampleInfo::Missing | SampleInfo::Invalid => None,
            });
            sample_files = info;
            ndms_custom::compiler::sample_names(&source)
                .unwrap_or_default()
                .into_iter()
                .zip(info)
                .map(|(name, info)| match info {
                    SampleInfo::Empty => name,
                    SampleInfo::Missing => format!("{name} · Missing WAV"),
                    SampleInfo::Invalid => format!("{name} · Invalid WAV"),
                    SampleInfo::Audio { seconds, .. } => format!("{name} · {seconds:.2} s"),
                })
                .collect()
        } else {
            Vec::new()
        };
        Arc::new(Self {
            target,
            sample_labels,
            sample_files,
            sample_pcm_bytes,
            source,
            validation,
            samples,
            generation: session.stamp().generation,
            rack_layout: target.layout(session),
            master_chain: matches!(
                target,
                Target::Master(_)
                    | Target::Rack {
                        owner: RackOwner::Master(_),
                        ..
                    }
            )
            .then(|| master_chain(document)),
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
        self.generation == session.stamp().generation
            && self.target.layout(session) == self.rack_layout
            && resolve(session, self.target)
                .is_some_and(|(row, _)| self.stored_at(session.document(), row).is_some())
    }

    fn stored_at(&self, document: &ProjectDocument, position: Row) -> Option<bundle::Stored> {
        if self
            .master_chain
            .is_some_and(|digest| digest != master_chain(document))
        {
            return None;
        }
        let row = position.get(document.manifest());
        if !row["pluginId"].is_null() {
            return None;
        }
        if self.target.rack_address().is_some() {
            self.target
                .read_child(document, row)
                .ok()
                .map(|(stored, _)| stored)
        } else {
            bundle::read(document, row).ok()
        }
        .filter(|stored| stored.identity == self.identity)
    }
}

fn master_chain(document: &ProjectDocument) -> ProgramDigest {
    let devices = &document.manifest()["master"]["devices"];
    ProgramDigest::of(&serde_json::to_vec(devices).expect("JSON value serializes"))
}

fn resolve(session: &ProjectSession, target: Target) -> Option<(Row, &Value)> {
    let manifest = session.document().manifest();
    let device = match target {
        Target::Track(device)
        | Target::Rack {
            owner: RackOwner::Track(device),
            ..
        } => device,
        Target::Rack {
            owner: RackOwner::Master(slot),
            ..
        } => {
            let position = Row::Master(slot);
            let row = position.get(manifest);
            return review_targets::rack_input(DeviceKind::Audio, row).map(|_| (position, row));
        }
        Target::Master(slot) => {
            let position = Row::Master(slot);
            let row = position.get(manifest);
            return (row["pluginId"].is_null() && kind(DeviceKind::Audio, row).is_some())
                .then_some((position, row));
        }
    };
    let track = session.track_index(device.track)?;
    let node = &manifest["tracks"][track];
    let (stage, values) = match device.stage {
        DeviceKind::Audio => (0, node["devices"].as_array()?.as_slice()),
        DeviceKind::Midi => (1, node["midiEffects"].as_array()?.as_slice()),
        DeviceKind::Instrument => (2, std::slice::from_ref(&node["instrument"])),
    };
    let (slot, row) = values.iter().enumerate().find(|(slot, row)| {
        session.device_id(device.track, device.stage, *slot) == Some(device.id)
            && row["pluginId"].is_null()
            && if target.rack_address().is_some() {
                review_targets::rack_input(device.stage, row).is_some()
            } else {
                kind(device.stage, row).is_some()
            }
    })?;
    Some((Row::Track { track, stage, slot }, row))
}

fn visit(manifest: &mut Value, mut emit: impl FnMut(Row, &mut Value)) {
    if let Some(tracks) = manifest.get_mut("tracks").and_then(Value::as_array_mut) {
        for (track, node) in tracks.iter_mut().enumerate() {
            for (stage, field, device_kind) in [
                (0, "devices", DeviceKind::Audio),
                (1, "midiEffects", DeviceKind::Midi),
            ] {
                if let Some(rows) = node.get_mut(field).and_then(Value::as_array_mut) {
                    for (slot, row) in rows.iter_mut().enumerate() {
                        if kind(device_kind, row).is_some() {
                            emit(Row::Track { track, stage, slot }, row);
                        }
                    }
                }
            }
            if let Some(row) = node.get_mut("instrument")
                && kind(DeviceKind::Instrument, row).is_some()
            {
                emit(
                    Row::Track {
                        track,
                        stage: 2,
                        slot: 0,
                    },
                    row,
                );
            }
        }
    }
    if let Some(rows) = manifest
        .pointer_mut("/master/devices")
        .and_then(Value::as_array_mut)
    {
        for (slot, row) in rows.iter_mut().enumerate() {
            if kind(DeviceKind::Audio, row).is_some() {
                emit(Row::Master(slot), row);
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
#[cfg(test)]
pub(crate) use tests::mono_wav;
