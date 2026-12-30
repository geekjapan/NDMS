// SPDX-License-Identifier: AGPL-3.0-only

use crate::settings::loc;
use std::time::Instant;

use ndms_plugins::{PluginEffect, prepare_playback_for_callback};
use ndms_session::{CvDevice, DeviceKind};

use super::*;
use crate::studio::{CvPort, CvPorts};

mod journal;
#[cfg(all(test, target_os = "linux"))]
mod preparation;
use journal::{Journal, Marker};

const LOAD_WAIT: Duration = Duration::from_secs(30);
const LOAD_WATCHDOG: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Clone, Copy)]
pub(crate) struct CardFacts {
    pub parameters: usize,
    pub latency_ms: f64,
}

impl From<&PluginInfo> for CardFacts {
    fn from(info: &PluginInfo) -> Self {
        Self {
            parameters: info.parameters.len(),
            latency_ms: if info.sample_rate > 0.0 {
                1000.0 * f64::from(info.latency_frames) / info.sample_rate
            } else {
                0.0
            },
        }
    }
}

/// EngineCvTopology.cpp:70-86 offers every control of a plug-in.
pub(super) fn cv_ports(
    parameters: &[ndms_plugins::ParameterInfo],
    values: &[f32],
) -> Arc<[CvPort]> {
    parameters
        .iter()
        .zip(values)
        .enumerate()
        .filter_map(|(index, (parameter, &value))| {
            let (min, max) = (f64::from(parameter.min), f64::from(parameter.max));
            let value = (f64::from(value) - min) / (max - min);
            value.is_finite().then(|| CvPort {
                index,
                name: parameter.name.clone(),
                value: value.clamp(0.0, 1.0),
            })
        })
        .collect()
}

pub(crate) enum Status {
    Loading,
    TimedOut,
    Ready,
    Attaching,
    Failed(String),
}

pub(crate) enum Action {
    KeepWaiting,
    GiveUp,
    Retry,
}

pub(super) struct Ready {
    pub binding: HostedBinding,
    pub host: PluginControl,
    pub effect: PluginEffect,
    pub info: PluginInfo,
}

impl Status {
    pub(crate) fn show(&self, ui: &mut Ui, instrument: bool) -> Option<Action> {
        let action = match self {
            Self::Loading => {
                ui.spinner();
                ui.label(secondary(loc("Loading plug-in for playback…")));
                ui.button(loc("Cancel")).clicked().then_some(Action::GiveUp)
            }
            Self::TimedOut => {
                ui.colored_label(role("Warning"), loc("Plug-in isn't responding."));
                match ui.button(loc("Keep waiting")).clicked() {
                    true => Some(Action::KeepWaiting),
                    false => ui
                        .button(loc("Give up"))
                        .clicked()
                        .then_some(Action::GiveUp),
                }
            }
            Self::Ready => {
                ui.label(secondary(loc("Plug-in ready for playback.")));
                return None;
            }
            Self::Attaching => {
                ui.spinner();
                ui.label(secondary(loc("Connecting plug-in to playback…")));
                None
            }
            Self::Failed(reason) => {
                ui.colored_label(role("Warning"), loc("Plug-in couldn't load for playback."));
                ui.label(secondary(reason));
                ui.button(loc("Try again"))
                    .clicked()
                    .then_some(Action::Retry)
            }
        };
        ui.label(secondary(if instrument {
            "Instrument is silent until it loads."
        } else {
            "Effect passes audio through until it loads."
        }));
        action
    }
}

struct Launch {
    receiver: mpsc::Receiver<Result<Starting, String>>,
    cancel: CancelPreparation,
}

struct Starting {
    control: PluginControl,
    effect: PluginEffect,
    _marker: Option<Marker>,
}

enum Phase {
    Preparing(Launch),
    Loading(Box<Starting>),
    Ready(Box<Ready>),
    Submitted(GraphStamp),
    Failed(String),
}

struct Entry {
    binding: HostedBinding,
    rate: u32,
    frames: usize,
    deadline: Instant,
    phase: Phase,
}

#[derive(Default)]
pub(super) struct Loads {
    entries: Vec<Entry>,
    pub(super) refresh: bool,
    journal: Journal,
}

impl HostedBinding {
    pub(super) fn same_instance(&self, other: &Self) -> bool {
        self.owner == other.owner
            && self.id == other.id
            && self.state == other.state
            && self.rack.as_ref().map(|leaf| &leaf.state)
                == other.rack.as_ref().map(|leaf| &leaf.state)
            && same_binary(self.binary.as_ref(), other.binary.as_ref())
    }

    pub(super) fn rack_address(&self) -> Option<ndms_session::RackHostedAddress> {
        self.rack.as_ref().map(|leaf| leaf.address)
    }

    fn is_instrument(&self) -> bool {
        self.rack_address()
            .map_or(self.slot.is_none(), |address| address.slot.is_none())
    }

    #[cfg(all(test, target_os = "linux"))]
    pub(super) fn bypass_pending(&self, manifest: &mut serde_json::Value) {
        bypass(manifest, self.track, self.slot);
    }
}

fn bypass(manifest: &mut serde_json::Value, track: Option<usize>, slot: Option<usize>) {
    let owner = match track {
        Some(track) => &mut manifest["tracks"][track],
        None => &mut manifest["master"],
    };
    match slot {
        Some(slot) => owner["devices"][slot]["bypassed"] = serde_json::Value::Bool(true),
        None => {
            owner["instrument"]["bypassed"] = serde_json::Value::Bool(true);
            if let Some(lanes) = owner["automation"].as_array_mut() {
                lanes.retain(|lane| {
                    !(lane["target"].as_i64() == Some(3)
                        && lane["deviceIndex"].as_i64().is_none_or(|slot| slot < 0))
                });
            }
        }
    }
}

pub(super) fn playback_document(
    document: ProjectDocument,
    inserts: &[HostedBinding],
) -> Result<ProjectDocument, String> {
    let source = document.manifest();
    let mut temporary = None;
    let mut check = |track, slot: Option<usize>, device: &serde_json::Value| {
        let kind = if slot.is_some() {
            "builtinKind"
        } else {
            "kind"
        };
        if device[kind] != -1 || device["bypassed"] == true {
            return;
        }
        let Some(plugin) = device["pluginId"]
            .as_str()
            .and_then(|id| id.parse::<PluginId>().ok())
        else {
            return;
        };
        if !inserts.iter().any(|binding| {
            binding.rack.is_none()
                && binding.track == track
                && binding.slot == slot
                && binding.id == plugin
        }) {
            bypass(temporary.get_or_insert_with(|| source.clone()), track, slot);
        }
    };
    let tracks = array(&source["tracks"])
        .iter()
        .enumerate()
        .map(|(index, row)| (Some(index), row));
    for (track, row) in tracks.chain([(None, &source["master"])]) {
        if track.is_some() {
            check(track, None, &row["instrument"]);
        }
        for (slot, device) in array(&row["devices"]).iter().enumerate() {
            check(track, Some(slot), device);
        }
    }
    match temporary {
        Some(manifest) => document
            .with_manifest(manifest)
            .map_err(|error| error.to_string()),
        None => Ok(document),
    }
}

impl Loads {
    pub(super) fn clear(&mut self) {
        self.refresh = false;
        self.entries.clear();
    }

    pub(super) fn is_empty(&self) -> bool {
        !self.refresh && self.entries.is_empty()
    }

    pub(super) fn revoke(&mut self, owner: HostedOwner) {
        self.entries.retain(|entry| entry.binding.owner != owner);
    }

    pub(super) fn disconnect(&mut self) {
        self.entries
            .retain(|entry| matches!(entry.phase, Phase::Failed(_)));
    }

    pub(super) fn advance_submitted(&mut self, old: GraphStamp, target: GraphStamp) {
        for entry in &mut self.entries {
            if let Phase::Submitted(submitted) = &mut entry.phase
                && *submitted == old
            {
                *submitted = target;
            }
        }
    }

    pub(super) fn sync(
        &mut self,
        ctx: &Context,
        session: &ProjectSession,
        plan: &HostedPlan,
        previous: &[HostedWorker],
        rate: u32,
        frames: usize,
    ) {
        self.refresh = false;
        let installed = |binding: &HostedBinding| {
            previous
                .iter()
                .any(|worker| worker.binding.same_instance(binding))
        };
        let target = stamp(session);
        self.entries.retain_mut(|entry| {
            if matches!(entry.phase, Phase::Submitted(old) if old != target)
                || installed(&entry.binding)
            {
                return false;
            }
            let Some(current) = plan
                .inserts
                .iter()
                .find(|binding| binding.same_instance(&entry.binding))
            else {
                return false;
            };
            if matches!(entry.phase, Phase::Failed(_)) {
                entry.rate = rate;
                entry.frames = frames;
            } else if entry.rate != rate || entry.frames < frames {
                return false;
            }
            if current.track != entry.binding.track
                || current.slot != entry.binding.slot
                || current.rack_address() != entry.binding.rack_address()
            {
                entry.binding = current.clone();
            }
            true
        });
        for binding in &plan.inserts {
            if !installed(binding)
                && !self
                    .entries
                    .iter()
                    .any(|entry| entry.binding.same_instance(binding))
            {
                let entry = if self.journal.contains(binding.id) {
                    Entry {
                        binding: binding.clone(),
                        rate,
                        frames,
                        deadline: Instant::now(),
                        phase: Phase::Failed("NDMS stopped while this plug-in was loading.".into()),
                    }
                } else {
                    Entry::start(
                        ctx,
                        session,
                        binding.clone(),
                        rate,
                        frames,
                        self.journal.root.clone(),
                    )
                };
                self.entries.push(entry);
            }
        }
    }

    pub(super) fn poll(&mut self, ctx: &Context, stamp: GraphStamp, graph_pending: bool) -> bool {
        let mut ready = false;
        for entry in &mut self.entries {
            let phase = match &mut entry.phase {
                Phase::Preparing(launch) => match launch.receiver.try_recv() {
                    Ok(Ok(worker)) => Some(Phase::Loading(Box::new(worker))),
                    Ok(Err(reason)) => Some(Phase::Failed(reason)),
                    Err(mpsc::TryRecvError::Disconnected) => {
                        Some(Phase::Failed("Plug-in preparation stopped.".into()))
                    }
                    Err(mpsc::TryRecvError::Empty) => None,
                },
                Phase::Loading(worker) => match worker.control.poll_event() {
                    Some(PluginEvent::Ready(info))
                        if info.instrument == entry.binding.is_instrument() =>
                    {
                        let Phase::Loading(worker) =
                            std::mem::replace(&mut entry.phase, Phase::Submitted(stamp))
                        else {
                            unreachable!()
                        };
                        Some(Phase::Ready(Box::new(Ready {
                            binding: entry.binding.clone(),
                            host: worker.control,
                            effect: worker.effect,
                            info,
                        })))
                    }
                    Some(PluginEvent::Ready(_)) => Some(Phase::Failed(
                        "The plug-in has a different device type.".into(),
                    )),
                    Some(PluginEvent::Failed(error)) => Some(Phase::Failed(error.to_string())),
                    _ => None,
                },
                Phase::Submitted(target) if !graph_pending && *target == stamp => Some(
                    Phase::Failed("The prepared plug-in could not join playback.".into()),
                ),
                _ => None,
            };
            if let Some(phase) = phase {
                if let Phase::Failed(reason) = phase {
                    entry.retire(reason);
                } else {
                    if matches!(phase, Phase::Ready(_)) {
                        self.journal.loaded(entry.binding.id);
                    }
                    entry.phase = phase;
                }
                ctx.request_repaint();
            }
            ready |= matches!(entry.phase, Phase::Ready(_));
            if matches!(entry.phase, Phase::Preparing(_) | Phase::Loading(_)) {
                ctx.request_repaint_after(Duration::from_millis(100));
            }
        }
        ready
    }

    pub(super) fn stage_graph(
        &mut self,
        session: &ProjectSession,
        mut plan: HostedPlan,
        include_ready: bool,
    ) -> LiveHostedPlan {
        let mut ready = Vec::new();
        plan.inserts.retain(|binding| {
            let Some(entry) = self
                .entries
                .iter_mut()
                .find(|entry| entry.binding.same_instance(binding))
            else {
                return true;
            };
            if include_ready && matches!(entry.phase, Phase::Ready(_)) {
                let Phase::Ready(worker) =
                    std::mem::replace(&mut entry.phase, Phase::Submitted(stamp(session)))
                else {
                    unreachable!()
                };
                ready.push(*worker);
                return true;
            }
            false
        });
        LiveHostedPlan {
            plan,
            ready,
            attach: false,
        }
    }

    pub(super) fn statuses(
        &self,
        session: &ProjectSession,
    ) -> HashMap<(TrackId, DeviceId), Status> {
        self.entries
            .iter()
            .filter_map(|entry| {
                let (track, device) = match entry.binding.owner {
                    HostedOwner::Track { track, device }
                    | HostedOwner::Rack { track, device, .. } => (track, device),
                    HostedOwner::Master(_) => return None,
                };
                entry
                    .matches(session)
                    .then(|| ((track, device), entry.status()))
            })
            .collect()
    }

    pub(super) fn master_status(
        &self,
        session: &ProjectSession,
        slot: usize,
        plugin: PluginId,
    ) -> Option<Status> {
        let owner = HostedOwner::Master(session.master_audio_device_id(slot)?);
        self.entries
            .iter()
            .find(|entry| {
                entry.binding.owner == owner && entry.binding.id == plugin && entry.matches(session)
            })
            .map(Entry::status)
    }

    pub(super) fn act(
        &mut self,
        ctx: &Context,
        session: &ProjectSession,
        owner: HostedOwner,
        plugin: Option<PluginId>,
        action: Action,
    ) {
        let Some(entry) = self.entries.iter_mut().find(|entry| {
            entry.binding.owner == owner
                && plugin.is_none_or(|plugin| plugin == entry.binding.id)
                && entry.matches(session)
        }) else {
            return;
        };
        match (&entry.phase, action) {
            (Phase::Preparing(_) | Phase::Loading(_), Action::KeepWaiting) => {
                entry.deadline = Instant::now() + LOAD_WAIT;
            }
            (Phase::Preparing(_) | Phase::Loading(_) | Phase::Ready(_), Action::GiveUp) => {
                entry.retire("The plug-in load was skipped.".into());
            }
            (Phase::Failed(_), Action::Retry) => {
                *entry = Entry::start(
                    ctx,
                    session,
                    entry.binding.clone(),
                    entry.rate,
                    entry.frames,
                    self.journal.root.clone(),
                );
            }
            _ => {}
        }
        ctx.request_repaint();
    }
}

impl Drop for Entry {
    fn drop(&mut self) {
        self.retire(String::new());
    }
}

impl Entry {
    fn retire(&mut self, reason: String) {
        let retired = std::mem::replace(&mut self.phase, Phase::Failed(reason));
        if let Phase::Preparing(launch) = &retired {
            launch.cancel.0.store(true, Ordering::Release);
        }
        if matches!(
            retired,
            Phase::Preparing(_) | Phase::Loading(_) | Phase::Ready(_)
        ) {
            // PluginControl joins its worker on drop.
            std::thread::spawn(move || drop(retired));
        }
    }

    fn matches(&self, session: &ProjectSession) -> bool {
        let row = match self.binding.owner {
            HostedOwner::Track { track, device } => session
                .hosted_device(track, device, self.binding.id)
                .map(|(_, row)| row),
            HostedOwner::Master(device) => master_slot(session, device)
                .and_then(|slot| session.hosted_effect(HostedEffect::Master(slot), self.binding.id))
                .map(|(_, _, row)| row),
            HostedOwner::Rack {
                track,
                rack,
                device,
            } => {
                return session
                    .hosted_rack_child(track, rack, device, self.binding.id)
                    .is_some_and(|current| {
                        !current.bypassed
                            && self
                                .binding
                                .rack
                                .as_ref()
                                .is_some_and(|leaf| leaf.state == current.state)
                    });
            }
        };
        row.is_some_and(|row| {
            row["bypassed"] != true && row["state"].as_str() == self.binding.state.as_deref()
        })
    }

    fn status(&self) -> Status {
        match &self.phase {
            Phase::Preparing(_) | Phase::Loading(_) if Instant::now() >= self.deadline => {
                Status::TimedOut
            }
            Phase::Failed(reason) => Status::Failed(reason.clone()),
            Phase::Ready(_) => Status::Ready,
            Phase::Submitted(_) => Status::Attaching,
            _ => Status::Loading,
        }
    }

    fn start(
        ctx: &Context,
        session: &ProjectSession,
        binding: HostedBinding,
        rate: u32,
        frames: usize,
        journal: Option<std::path::PathBuf>,
    ) -> Self {
        let (tx, receiver) = mpsc::sync_channel(1);
        let cancelled = Arc::new(AtomicBool::new(false));
        let cancel = CancelPreparation(cancelled.clone());
        let ctx = ctx.clone();
        let document = session.document().clone();
        let launch = binding.clone();
        let thread = std::thread::Builder::new()
            .name("ndms-hosted-prepare".into())
            .spawn(move || {
                let result = (|| {
                    let config = PlaybackConfig {
                        worker: installed_worker("ndms-plugin-host")?,
                        id: launch.id,
                        sample_rate: rate,
                        initial_state: initial_state(&document, &launch)?,
                        timeout: HOST_WAIT,
                    };
                    let owner = match launch.track {
                        Some(track) => &document.manifest()["tracks"][track],
                        None => &document.manifest()["master"],
                    };
                    let device = match launch.slot {
                        Some(slot) => &owner["devices"][slot],
                        None => &owner["instrument"],
                    };
                    let identifier = launch.id.to_string();
                    let marker = journal.as_deref().and_then(|root| {
                        let name = launch
                            .rack
                            .is_none()
                            .then(|| {
                                device["pluginName"]
                                    .as_str()
                                    .or_else(|| device["name"].as_str())
                            })
                            .flatten()
                            .filter(|name| !name.is_empty())
                            .unwrap_or(&identifier);
                        Marker::begin(root, launch.id, name).ok()
                    });
                    if cancelled.load(Ordering::Acquire) {
                        return Err("Plug-in preparation cancelled.".into());
                    }
                    let (control, effect) =
                        prepare_playback_for_callback(config, launch.binary, frames, LOAD_WATCHDOG)
                            .map_err(|error| error.to_string())?;
                    Ok(Starting {
                        control,
                        effect,
                        _marker: marker,
                    })
                })();
                if tx.send(result).is_ok() {
                    ctx.request_repaint();
                }
            });
        let phase = match thread {
            Ok(_) => Phase::Preparing(Launch { receiver, cancel }),
            Err(error) => Phase::Failed(error.to_string()),
        };
        Self {
            binding,
            rate,
            frames,
            deadline: Instant::now() + LOAD_WAIT,
            phase,
        }
    }
}

impl Playback {
    #[cfg(any(
        target_os = "macos",
        all(
            any(windows, target_os = "linux"),
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    ))]
    pub(crate) fn set_rack_hosted(
        &mut self,
        session: &ProjectSession,
        request: crate::devices_editor::RackHostedRequest,
        binary: Option<ApprovedBinary>,
    ) -> Result<bool, String> {
        let device = session
            .rack_hosted_id(request.rack, request.address)
            .ok_or("The rack plug-in changed before approval.")?;
        let owner = HostedOwner::Rack {
            track: request.track,
            rack: request.rack,
            device,
        };
        if session.stamp() != request.stamp
            || session
                .hosted_rack_child(request.track, request.rack, device, request.plugin)
                .is_none()
        {
            return Err("The rack plug-in changed before approval.".into());
        }
        if !request.enabled {
            return Ok(self.revoke_hosted_owner(session, owner));
        }
        if request.plugin.binary_format() != binary.as_ref().map(ApprovedBinary::format) {
            return Err("This rack plug-in needs approval for its exact binary.".into());
        }
        self.install_hosted_consent(
            session,
            Consent {
                owner,
                id: request.plugin,
                generation: request.stamp.generation,
                binary,
            },
        )
        .map(|()| false)
    }

    #[cfg(any(
        target_os = "macos",
        all(
            any(windows, target_os = "linux"),
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    ))]
    pub(crate) fn track_hosted_approvals(
        &self,
        session: &ProjectSession,
    ) -> impl Iterator<Item = ((u64, DeviceId, PluginId), Option<ApprovedBinary>)> {
        self.hosted_approvals(session, |owner| match owner {
            HostedOwner::Track { device, .. } => Some(device),
            HostedOwner::Master(_) | HostedOwner::Rack { .. } => None,
        })
    }

    /// Every approved plug-in, on tracks, on Master and in racks.
    pub(crate) fn all_hosted_approvals(
        &self,
        session: &ProjectSession,
    ) -> impl Iterator<Item = ((u64, DeviceId, PluginId), Option<ApprovedBinary>)> {
        self.hosted_approvals(session, |owner| match owner {
            HostedOwner::Track { device, .. }
            | HostedOwner::Master(device)
            | HostedOwner::Rack { device, .. } => Some(device),
        })
    }

    fn hosted_approvals(
        &self,
        session: &ProjectSession,
        device: impl Fn(HostedOwner) -> Option<DeviceId>,
    ) -> impl Iterator<Item = ((u64, DeviceId, PluginId), Option<ApprovedBinary>)> {
        self.hosted_permissions.iter().filter_map(move |consent| {
            let device = device(consent.owner)?;
            resolve_consent(session, consent)?;
            Some((
                (consent.generation, device, consent.id),
                consent.binary.clone(),
            ))
        })
    }

    #[cfg(any(
        target_os = "macos",
        all(
            any(windows, target_os = "linux"),
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    ))]
    pub(crate) fn master_hosted_approvals(
        &self,
        session: &ProjectSession,
    ) -> impl Iterator<Item = (DeviceId, PluginId, Option<ApprovedBinary>)> {
        self.hosted_permissions.iter().filter_map(|consent| {
            let HostedOwner::Master(device) = consent.owner else {
                return None;
            };
            resolve_consent(session, consent)?;
            Some((device, consent.id, consent.binary.clone()))
        })
    }

    #[cfg(any(
        target_os = "macos",
        all(
            any(windows, target_os = "linux"),
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    ))]
    pub(crate) fn rack_hosted_approvals(
        &self,
        session: &ProjectSession,
    ) -> HashMap<DeviceId, Option<ApprovedBinary>> {
        self.hosted_permissions
            .iter()
            .filter_map(|consent| {
                let HostedOwner::Rack { device, .. } = consent.owner else {
                    return None;
                };
                resolve_consent(session, consent).map(|_| (device, consent.binary.clone()))
            })
            .collect()
    }

    #[cfg(any(
        target_os = "macos",
        all(
            any(windows, target_os = "linux"),
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    ))]
    pub(crate) fn rack_hosted_parameters(
        &self,
        session: &ProjectSession,
    ) -> HashMap<DeviceId, Arc<[ndms_plugins::ParameterInfo]>> {
        self.hosted_workers
            .iter()
            .filter_map(|worker| {
                let binding = &worker.binding;
                let HostedOwner::Rack { device, .. } = binding.owner else {
                    return None;
                };
                self.hosted_permissions
                    .iter()
                    .any(|consent| {
                        consent.owner == binding.owner
                            && consent.id == binding.id
                            && same_binary(consent.binary.as_ref(), binding.binary.as_ref())
                            && resolve_consent(session, consent).is_some()
                    })
                    .then(|| (device, worker.parameters.clone()))
            })
            .collect()
    }

    pub(crate) fn recover_hosted_loads(
        &mut self,
        state_root: &std::path::Path,
    ) -> std::io::Result<Vec<String>> {
        let (journal, interrupted) = Journal::open(state_root)?;
        self.hosted_loads.journal = journal;
        Ok(interrupted)
    }

    pub(crate) fn track_hosted_facts(
        &self,
        session: &ProjectSession,
    ) -> HashMap<DeviceId, CardFacts> {
        if !self.installed_hosted_workers_ready(session) {
            return HashMap::new();
        }
        self.current_track_workers(session)
            .map(|(device, worker)| (device, worker.facts))
            .collect()
    }

    /// The controls that the graph can offer for each approved, running plug-in.
    pub(crate) fn plugin_cv_ports(&self, session: &ProjectSession) -> CvPorts {
        self.current_track_workers(session)
            .map(|(id, worker)| (CvDevice::Track { id }, worker))
            .chain(self.current_master_workers(session))
            .chain(self.current_rack_workers(session))
            .map(|(device, worker)| (device, worker.cv_ports.clone()))
            .collect()
    }

    #[cfg(all(test, unix))]
    pub(crate) fn install_test_cv_workers(
        &mut self,
        session: &ProjectSession,
        mut ports_for: impl FnMut(PluginId) -> Vec<(ndms_plugins::ParameterInfo, f32)>,
    ) {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let plan = self.hosted_plan(session).unwrap();
        let cancelled = AtomicBool::new(false);
        let mut ready = Vec::new();
        for (index, binding) in plan.inserts.iter().cloned().enumerate() {
            let pairs = ports_for(binding.id);
            let params: Vec<_> = pairs
                .iter()
                .map(|(p, _)| {
                    serde_json::json!({
                        "id": p.id, "name": p.name,
                        "min": p.min, "max": p.max, "default": p.default,
                    })
                })
                .collect();
            let values: serde_json::Map<String, serde_json::Value> = pairs
                .iter()
                .map(|(p, v)| (p.id.to_string(), serde_json::json!(v)))
                .collect();
            let instrument = binding.slot.is_none()
                && binding
                    .rack_address()
                    .is_none_or(|address| address.slot.is_none());
            let worker = dir.path().join(format!("worker_{index}"));
            let script = format!(
                concat!(
                    "#!/usr/bin/python3\n",
                    "import json, struct, sys\n",
                    "PARAMS = json.loads({params:?})\n",
                    "VALUES = json.loads({values:?})\n",
                    "INSTRUMENT = {instrument}\n",
                    "while True:\n",
                    "    header = sys.stdin.buffer.read(8)\n",
                    "    if not header: break\n",
                    "    magic, length = struct.unpack('<4sI', header)\n",
                    "    req = json.loads(sys.stdin.buffer.read(length))\n",
                    "    op, args = req['op'], req.get('args')\n",
                    "    if op in ('open', 'open_binary'):\n",
                    "        reply = {{'result': 'info', 'data': {{\n",
                    "            'descriptor': {{'id': args['id'], 'name': 'Synthetic', 'instrument': INSTRUMENT, 'version': 1}},\n",
                    "            'sample_rate': args['sample_rate'], 'latency_frames': 0,\n",
                    "            'parameter_timing': 'block_start', 'instrument': INSTRUMENT, 'parameters': PARAMS,\n",
                    "        }}}}\n",
                    "    elif op == 'get_parameter':\n",
                    "        reply = {{'result': 'parameter', 'data': VALUES[str(args['id'])]}}\n",
                    "    elif op == 'process':\n",
                    "        reply = {{'result': 'audio', 'data': args['input']}}\n",
                    "    else:\n",
                    "        reply = {{'result': 'done'}}\n",
                    "    payload = json.dumps(reply).encode()\n",
                    "    sys.stdout.buffer.write(struct.pack('<4sI', magic, len(payload)) + payload)\n",
                    "    sys.stdout.buffer.flush()\n",
                    "    if op == 'close': break\n",
                ),
                params = serde_json::to_string(&params).unwrap(),
                values = serde_json::to_string(&values).unwrap(),
                instrument = if instrument { "True" } else { "False" },
            );
            std::fs::write(&worker, script).unwrap();
            std::fs::set_permissions(&worker, std::fs::Permissions::from_mode(0o700)).unwrap();
            let config = PlaybackConfig {
                worker,
                id: binding.id,
                sample_rate: 48_000,
                initial_state: None,
                timeout: HOST_WAIT,
            };
            let (mut host, effect) = match &binding.binary {
                Some(binary) => {
                    ndms_plugins::start_binary_playback_for_callback(config, binary, 64)
                }
                None => ndms_plugins::start_playback_for_callback(config, 64),
            }
            .unwrap();
            let info = wait_ready(&mut host, binding.id, &cancelled).unwrap();
            ready.push(Ready {
                binding,
                host,
                effect,
                info,
            });
        }
        let prepared = plan
            .prepare_live_with_ready(
                session.document(),
                48_000,
                Some(64),
                vec![],
                (&cancelled, None),
                (ready, true),
            )
            .unwrap();
        self.hosted_workers = prepared.workers;
    }

    fn current_master_workers<'a>(
        &'a self,
        session: &'a ProjectSession,
    ) -> impl Iterator<Item = (CvDevice, &'a HostedWorker)> {
        self.hosted_workers.iter().filter_map(|worker| {
            let binding = &worker.binding;
            let HostedOwner::Master(device) = binding.owner else {
                return None;
            };
            let (_, index, node) = session.hosted_automation_device(device, binding.id)?;
            (node["bypassed"] != true
                && node["state"].as_str() == binding.state.as_deref()
                && self.is_approved(session, binding))
            .then_some((
                CvDevice::Master {
                    index: index?,
                    kind_id: -1,
                },
                worker,
            ))
        })
    }

    fn current_rack_workers<'a>(
        &'a self,
        session: &'a ProjectSession,
    ) -> impl Iterator<Item = (CvDevice, &'a HostedWorker)> {
        self.hosted_workers.iter().filter_map(|worker| {
            let binding = &worker.binding;
            let HostedOwner::Rack {
                track,
                rack,
                device,
            } = binding.owner
            else {
                return None;
            };
            let leaf = session.hosted_rack_child(track, rack, device, binding.id)?;
            let same_state = (binding.rack.as_ref()).is_some_and(|old| old.state == leaf.state);
            let (stage, slot) = match leaf.address.slot {
                Some(slot) => (DeviceKind::Audio, slot),
                None => (DeviceKind::Instrument, 0),
            };
            (!leaf.bypassed && same_state && self.is_approved(session, binding)).then_some((
                CvDevice::Rack {
                    rack,
                    outer: leaf.address.drum,
                    chain: leaf.address.chain,
                    stage,
                    slot,
                    kind_id: -1,
                },
                worker,
            ))
        })
    }

    fn is_approved(&self, session: &ProjectSession, binding: &HostedBinding) -> bool {
        self.hosted_permissions.iter().any(|permission| {
            permission.owner == binding.owner
                && permission.id == binding.id
                && permission.generation == session.stamp().generation
                && same_binary(permission.binary.as_ref(), binding.binary.as_ref())
        })
    }

    fn current_track_workers<'a>(
        &'a self,
        session: &'a ProjectSession,
    ) -> impl Iterator<Item = (DeviceId, &'a HostedWorker)> {
        self.hosted_workers.iter().filter_map(|worker| {
            let binding = &worker.binding;
            let HostedOwner::Track { track, device } = binding.owner else {
                return None;
            };
            let (_, node) = session.hosted_device(track, device, binding.id)?;
            (node["bypassed"] != true
                && node["state"].as_str() == binding.state.as_deref()
                && self.is_approved(session, binding))
            .then_some((device, worker))
        })
    }

    pub(crate) fn hosted_load_status(
        &self,
        session: &ProjectSession,
    ) -> HashMap<(TrackId, DeviceId), Status> {
        self.hosted_loads.statuses(session)
    }

    pub(crate) fn hosted_load_action(
        &mut self,
        ctx: &Context,
        session: &ProjectSession,
        checked: ndms_session::Stamp,
        track: TrackId,
        device: DeviceId,
        action: Action,
    ) {
        if checked == session.stamp() {
            let owner = self
                .hosted_permissions
                .iter()
                .find_map(|consent| match consent.owner {
                    HostedOwner::Rack {
                        track: owner_track,
                        device: child,
                        ..
                    } if owner_track == track && child == device => Some(consent.owner),
                    _ => None,
                })
                .unwrap_or(HostedOwner::Track { track, device });
            self.hosted_loads.act(ctx, session, owner, None, action);
        }
    }

    pub(crate) fn master_hosted_load_action(
        &mut self,
        ctx: &Context,
        session: &ProjectSession,
        checked: ndms_session::Stamp,
        slot: usize,
        plugin: PluginId,
        action: Action,
    ) {
        if checked == session.stamp()
            && let Some(device) = session.master_audio_device_id(slot)
        {
            self.hosted_loads.act(
                ctx,
                session,
                HostedOwner::Master(device),
                Some(plugin),
                action,
            );
        }
    }

    pub(super) fn prepare_disconnected_hosted(&mut self, ctx: &Context, session: &ProjectSession) {
        if self.hosted_permissions.is_empty() {
            self.hosted_loads.clear();
            return;
        }
        let plan = match self.hosted_insert_plan(session) {
            Ok(plan) => plan,
            Err(error) => {
                self.hosted_loads.clear();
                self.error = Some(error);
                return;
            }
        };
        let settings = &self.route.settings;
        self.hosted_loads.sync(
            ctx,
            session,
            &plan,
            &[],
            settings.sample_rate.unwrap_or(48_000),
            settings.buffer_frames.unwrap_or(512) as usize,
        );
    }

    pub(super) fn poll_hosted_loads(
        &mut self,
        ctx: &Context,
        session: &ProjectSession,
        hold_hosted_attach: bool,
    ) {
        if self.hosted_loads.is_empty() || self.hosted_install.is_some() {
            return;
        }
        let target = stamp(session);
        // A pending graph was built against its own workers, possibly before an older attach won.
        if self.pending.is_some() {
            self.hosted_loads.poll(ctx, target, true);
            return;
        }
        let Some(output) = self.output.as_ref() else {
            if self.hosted_loads.refresh {
                self.prepare_disconnected_hosted(ctx, session);
            }
            self.hosted_loads.poll(ctx, target, false);
            return;
        };
        let config = output.config();
        let rate = config.sample_rate;
        let frames = config
            .buffer_frames
            .into_iter()
            .chain(output.status().callback_frames)
            .max();
        let Some(frames) = frames else { return };
        let Ok(plan) = self.hosted_insert_plan(session) else {
            return;
        };
        self.hosted_loads.sync(
            ctx,
            session,
            &plan,
            &self.hosted_workers,
            rate,
            frames as usize,
        );
        let ready = self.hosted_loads.poll(ctx, target, false);
        if !ready
            || !self.studio_ready(session)
            || hold_hosted_attach
            || self.device_action.is_some()
            || !self.studio_requests.is_empty()
        {
            return;
        }
        let Ok(plan) = self.live_hosted_plan(session) else {
            return;
        };
        let control = self.output.as_mut().expect("checked output").control();
        let Ok(request) = control.request_hosted_attach(target) else {
            return;
        };
        let mut plan = self.hosted_loads.stage_graph(session, plan, true);
        plan.attach = true;
        let result = prepare_graph(
            ctx,
            session,
            plan,
            rate,
            Some(frames),
            self.hosted_workers.clone(),
            GraphDestination::Publish {
                beat: self.beat,
                change: GraphChange::Edit,
            },
        );
        match result {
            Ok(mut job) => {
                job.hosted_attach = Some(request);
                self.pending = Some(job);
            }
            Err(error) => self.setup_failed(error),
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use ndms_engine::LiveMidiEvent;
    use ndms_midi::{MidiEvent, MidiEventKind};
    use ndms_session::{Command, DeviceKind};

    use crate::{Action as DesktopAction, Desktop, Workspace};
    use serde_json::json;

    #[test]
    fn f1669_saved_rack_macro_keeps_transport_ready_after_reopen_and_last_revoke() {
        use crate::devices_editor::RackHostedRequest;
        use ndms_plugins::{BinaryFormat, StagedBinary};
        use ndms_racks::{Chain, Child, MacroMapping, Payload, RackKind, RackState};
        use ndms_session::{RackEdit, RackHostedAddress};

        let plugin = PluginId::Vst2(42);
        let instrument = PluginId::Vst2(43);
        let mut drum = RackState::empty(RackKind::Drum);
        drum.chains.push(Chain {
            trigger: 60,
            instrument: Child {
                plugin_id: instrument.to_string(),
                payload: Payload::Bytes(b"opaque instrument program".to_vec()),
                ..Child::default()
            },
            effects: vec![Child {
                plugin_id: plugin.to_string(),
                ..Child::default()
            }],
            ..Chain::default()
        });
        drum.mappings.push(MacroMapping {
            macro_index: 0,
            chain: 0,
            device: 0,
            parameter: 0,
            min: 0.1,
            max: 0.9,
            curve: 0,
        });
        drum.mappings.push(MacroMapping {
            device: -1,
            ..drum.mappings[0]
        });
        drum.macro_values[0] = 0.75;
        let mut rack = RackState::empty(RackKind::Instrument);
        rack.chains.push(Chain {
            instrument: Child {
                kind: 4,
                payload: Payload::Rack(Box::new(drum)),
                ..Child::default()
            },
            ..Chain::default()
        });
        let (doc, reference) = ProjectDocument::new()
            .with_plugin_state(&rack.encode().unwrap())
            .unwrap();
        let doc = doc
            .with_manifest(json!({
                "formatVersion": 39,
                "tracks":[{"type":1, "instrument":{"kind":3,"state":reference},
                    "midiClips":[{"startBeat":0,"lengthBeats":2,"active":true,
                        "notes":[{"pitch":60,"start":0,"length":1,"velocity":0.8}]}]}]
            }))
            .unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let path = scratch.path().join("rack.nota");
        ndms_storage::save_as(&doc, &path).unwrap();
        let doc = ProjectDocument::open(&path).unwrap();
        assert!(Renderer::prepare(&doc, 48_000).is_err());
        let ctx = Context::default();
        let mut app = Desktop::empty(None, Vec::new());
        app.workspace = Some(Workspace::new(doc, &ctx, false));
        let deadline = Instant::now() + Duration::from_secs(5);
        let workspace = app.workspace.as_mut().unwrap();
        while workspace.assets.validation.is_none() {
            assert!(Instant::now() < deadline);
            workspace.assets.poll();
            std::thread::yield_now();
        }
        assert!(app.play_ready());
        assert!(!app.export_ready());
        fn start_silent(app: &mut Desktop, ctx: &Context) {
            let workspace = app.workspace.as_ref().unwrap();
            app.playback
                .prepare_test_output(ctx, &workspace.session, Some(0.0))
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            while app.playback.connecting_output() {
                assert!(Instant::now() < deadline);
                app.playback
                    .poll_graph(ctx, &workspace.session, &workspace.song.tempo, false);
                std::thread::yield_now();
            }
            assert!(app.playback.playing, "{:?}", app.playback.error);
        }
        start_silent(&mut app, &ctx);

        let binary_path = scratch
            .path()
            .join(if cfg!(windows) { "Gain.dll" } else { "Gain.so" });
        std::fs::write(&binary_path, b"synthetic approval identity").unwrap();
        let binary = StagedBinary::stage(BinaryFormat::Vst2, &binary_path)
            .unwrap()
            .approve();
        let (mut effect_request, mut instrument_request) = {
            let session = &mut app.workspace.as_mut().unwrap().session;
            let track = session.track_id(0).unwrap();
            let rack = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
            let targets = [(Some(0), plugin), (None, instrument)];
            let edits = targets.map(|(slot, plugin_id)| Command::EditNestedDrumRack {
                rack,
                outer_chain: 0,
                edit: RackEdit::ActivateHostedChild {
                    chain: 0,
                    slot,
                    plugin_id,
                },
            });
            session.apply(session.stamp(), &edits).unwrap();
            let requests = targets.map(|(slot, plugin)| RackHostedRequest {
                stamp: session.stamp(),
                track,
                rack,
                rack_slot: None,
                address: RackHostedAddress {
                    drum: Some(0),
                    chain: 0,
                    slot,
                },
                plugin,
                enabled: true,
            });
            let [effect, instrument] = requests;
            let saved = session.rack_state(rack).unwrap();
            let drum = saved.chains[0].instrument.payload.rack().unwrap();
            assert_eq!(drum.mappings[1].device, -1);
            assert_eq!(
                drum.chains[0].instrument.payload.bytes(),
                Some(b"opaque instrument program".as_slice())
            );
            app.playback
                .set_rack_hosted(session, effect, Some(binary.clone()))
                .unwrap();
            (effect, instrument)
        };
        assert!(
            !app.export_ready(),
            "one consent left the instrument unbound"
        );
        let session = &app.workspace.as_ref().unwrap().session;
        app.playback
            .set_rack_hosted(session, instrument_request, Some(binary))
            .unwrap();
        assert!(app.export_ready());
        let session = &app.workspace.as_ref().unwrap().session;
        instrument_request.enabled = false;
        effect_request.enabled = false;
        assert!(
            app.playback
                .set_rack_hosted(session, instrument_request, None)
                .unwrap()
        );
        assert!(
            !app.playback
                .set_rack_hosted(session, effect_request, None)
                .unwrap()
        );
        assert!(!app.playback.hosted_plan(session).unwrap().is_active());
        assert!(app.play_ready());
        assert!(!app.export_ready());
        start_silent(&mut app, &ctx);
    }

    #[test]
    fn f1669_rack_load_is_dry_and_revocation_only_retires_its_own_approval() {
        use crate::devices_editor::RackHostedRequest;
        use ndms_plugins::{BinaryFormat, StagedBinary};
        use ndms_racks::{Chain, Child, Payload, RackKind, RackState};

        let scratch = tempfile::tempdir().unwrap();
        let path = scratch.path().join(if cfg!(target_os = "windows") {
            "Gain.dll"
        } else {
            "Gain.so"
        });
        std::fs::write(&path, b"synthetic binary identity").unwrap();
        let binary = StagedBinary::stage(BinaryFormat::Vst2, &path)
            .unwrap()
            .approve();
        let plugin = PluginId::Vst2(42);
        let mut rack = RackState::empty(RackKind::Audio);
        rack.chains = vec![Chain {
            effects: (0..2)
                .map(|_| Child {
                    plugin_id: plugin.to_string(),
                    bypassed: true,
                    payload: Payload::Bytes(b"saved effect settings".to_vec()),
                    ..Child::default()
                })
                .collect(),
            ..Chain::default()
        }];
        let (document, reference) = ProjectDocument::new()
            .with_plugin_state(&rack.encode().unwrap())
            .unwrap();
        let manifest = json!({
            "formatVersion":39,
            "tracks":[{
                "type":1, "instrument":{"kind":18},
                "midiClips":[{"startBeat":0,"lengthBeats":4,"active":true,
                    "notes":[{"pitch":60,"start":0,"length":2,"velocity":0.8}]}],
                "devices":[{"builtinKind":5,"state":reference}]
            }]
        });
        let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
        let track = session.track_id(0).unwrap();
        let rack = session.device_id(track, DeviceKind::Audio, 0).unwrap();
        let mut playback = Playback::default();
        let activate = |slot| Command::EditRack {
            rack,
            edit: ndms_session::RackEdit::ActivateHostedEffect {
                chain: 0,
                slot,
                plugin_id: plugin,
            },
        };
        session
            .apply(session.stamp(), &[activate(0), activate(1)])
            .unwrap();
        let mut request = RackHostedRequest {
            stamp: session.stamp(),
            track,
            rack,
            rack_slot: Some(0),
            address: ndms_session::RackHostedAddress {
                drum: None,
                chain: 0,
                slot: Some(0),
            },
            plugin,
            enabled: true,
        };
        assert!(playback.set_rack_hosted(&session, request, None).is_err());
        assert!(
            !playback
                .set_rack_hosted(&session, request, Some(binary.clone()))
                .unwrap()
        );
        request.address.slot = Some(1);
        assert!(
            !playback
                .set_rack_hosted(&session, request, Some(binary))
                .unwrap()
        );
        assert_eq!(playback.rack_hosted_approvals(&session).len(), 2);
        let approved = session.rack_effect_id(rack, 0, 0).unwrap();
        let sibling = session.rack_effect_id(rack, 0, 1).unwrap();
        let mut plan = playback.hosted_plan(&session).unwrap();
        assert_eq!(plan.inserts.len(), 2);
        assert!(plan.validate_freeze_track(session.document(), 0).is_ok());
        plan.inserts[0].id = PluginId::Vst2(43);
        assert!(plan.validate_freeze_track(session.document(), 0).is_err());
        plan.inserts[0].id = plugin;
        let binding = plan.inserts.remove(0);
        assert!(plan.validate_freeze_track(session.document(), 0).is_err());
        assert_eq!(
            initial_state(session.document(), &binding)
                .unwrap()
                .unwrap()
                .as_bytes(),
            b"saved effect settings"
        );
        let (sender, receiver) = mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        playback.hosted_loads.entries.push(Entry {
            binding,
            rate: 48_000,
            frames: 64,
            deadline: Instant::now(),
            phase: Phase::Preparing(Launch {
                receiver,
                cancel: CancelPreparation(cancelled.clone()),
            }),
        });
        let ctx = Context::default();
        assert!(matches!(
            playback.hosted_loads.statuses(&session)[&(track, approved)],
            Status::TimedOut
        ));
        playback.hosted_load_action(
            &ctx,
            &session,
            request.stamp,
            track,
            sibling,
            Action::GiveUp,
        );
        assert!(!cancelled.load(Ordering::Acquire));
        playback.hosted_load_action(
            &ctx,
            &session,
            request.stamp,
            track,
            approved,
            Action::KeepWaiting,
        );
        assert!(matches!(
            playback.hosted_loads.statuses(&session)[&(track, approved)],
            Status::Loading
        ));
        playback.hosted_load_action(
            &ctx,
            &session,
            request.stamp,
            track,
            approved,
            Action::GiveUp,
        );
        assert!(cancelled.load(Ordering::Acquire));
        drop(sender);
        assert!(matches!(
            playback.hosted_loads.statuses(&session)[&(track, approved)],
            Status::Failed(_)
        ));

        let dry_manifest = |document: &ProjectDocument| {
            let mut manifest = document.manifest().clone();
            manifest["tracks"][0]["devices"] = json!([]);
            manifest
        };
        let dry = session
            .document()
            .with_manifest(dry_manifest(session.document()))
            .unwrap();
        let dry = Renderer::prepare(&dry, 48_000)
            .unwrap()
            .render(256, 64)
            .unwrap();
        assert!(
            dry.frames
                .iter()
                .flatten()
                .any(|sample| sample.abs() > 0.001)
        );
        let output = Renderer::prepare(session.document(), 48_000)
            .unwrap()
            .render(256, 64)
            .unwrap();
        assert_eq!(output.frames, dry.frames);

        let target = stamp(&session);
        let render = || Renderer::prepare(session.document(), 48_000).unwrap();
        let (mut control, mut endpoint) = ndms_realtime::connect(render(), target);
        let different = session
            .document()
            .with_manifest(dry_manifest(session.document()))
            .unwrap();
        let rejected = control.request_hosted_attach(target).unwrap();
        let receipt = control
            .publish_hosted_attach(rejected, Renderer::prepare(&different, 48_000).unwrap())
            .unwrap();
        assert_eq!(receipt.outcome(), None);
        endpoint.process(&mut [[0.0; 2]; 64]);
        assert_eq!(
            receipt.outcome(),
            Some(ndms_realtime::HostedAttachOutcome::Rejected)
        );
        let accepted = control.request_hosted_attach(target).unwrap();
        let receipt = control.publish_hosted_attach(accepted, render()).unwrap();
        assert_eq!(receipt.outcome(), None);
        endpoint.process(&mut [[0.0; 2]; 64]);
        assert_eq!(
            receipt.outcome(),
            Some(ndms_realtime::HostedAttachOutcome::Applied)
        );

        session
            .apply(
                session.stamp(),
                &[Command::MoveRackChild {
                    rack,
                    chain: 0,
                    kind: DeviceKind::Audio,
                    slot: 0,
                    index: 1,
                }],
            )
            .unwrap();
        assert_eq!(session.rack_effect_id(rack, 0, 1), Some(approved));
        assert!(playback.set_rack_hosted(&session, request, None).is_err());
        request.stamp = session.stamp();
        request.enabled = false;
        assert!(!playback.set_rack_hosted(&session, request, None).unwrap());
        let remaining = playback.hosted_plan(&session).unwrap();
        assert_eq!(remaining.inserts.len(), 1);
        assert_eq!(remaining.inserts[0].rack_address().unwrap().slot, Some(0));
        assert_eq!(
            playback
                .rack_hosted_approvals(&session)
                .into_keys()
                .collect::<Vec<_>>(),
            [sibling]
        );

        session
            .apply(
                session.stamp(),
                &[Command::DuplicateRackChild {
                    rack,
                    chain: 0,
                    kind: DeviceKind::Audio,
                    slot: 0,
                    index: 0,
                }],
            )
            .unwrap();
        assert_eq!(session.rack_effect_id(rack, 0, 0), None);
        assert_eq!(session.rack_effect_id(rack, 0, 1), Some(sibling));
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.rack_effect_id(rack, 0, 0), Some(sibling));
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.rack_effect_id(rack, 0, 1), Some(sibling));

        session
            .apply(
                session.stamp(),
                &[Command::EditRack {
                    rack,
                    edit: ndms_session::RackEdit::RemoveChild {
                        chain: 0,
                        kind: DeviceKind::Audio,
                        slot: 1,
                    },
                }],
            )
            .unwrap();
        assert!(playback.rack_hosted_approvals(&session).is_empty());
        assert!(!playback.hosted_plan(&session).unwrap().is_active());
        session.undo(session.stamp()).unwrap();
        assert_eq!(
            playback
                .rack_hosted_approvals(&session)
                .into_keys()
                .collect::<Vec<_>>(),
            [sibling]
        );
        let document = session.document().clone();
        session.replace(document);
        assert!(!playback.hosted_plan(&session).unwrap().is_active());
    }

    #[test]
    fn f1669_instrument_and_drum_rack_loads_are_isolated_and_keep_saved_state() {
        use crate::devices_editor::RackHostedRequest;
        use ndms_plugins::{BinaryFormat, StagedBinary};
        use ndms_racks::{Chain, Child, Payload, RackKind, RackState};
        use ndms_session::{RackEdit, RackHostedAddress};

        let scratch = tempfile::tempdir().unwrap();
        let path = scratch
            .path()
            .join(if cfg!(windows) { "Rack.dll" } else { "Rack.so" });
        std::fs::write(&path, b"identity only").unwrap();
        let binary = StagedBinary::stage(BinaryFormat::Vst2, &path)
            .unwrap()
            .approve();
        let plugin = PluginId::Vst2(42);
        let state = vec![7; 32 * 1024 + 1];
        let leaf = |state: Vec<u8>| Child {
            plugin_id: plugin.to_string(),
            bypassed: true,
            payload: Payload::Bytes(state),
            ..Child::default()
        };
        let mut drum = RackState::empty(RackKind::Drum);
        drum.chains = vec![
            Chain {
                instrument: leaf(b"saved pad instrument".to_vec()),
                trigger: 61,
                ..Chain::default()
            },
            Chain {
                instrument: Child {
                    kind: 18,
                    ..Child::default()
                },
                effects: vec![leaf(b"saved pad insert".to_vec())],
                trigger: 60,
                ..Chain::default()
            },
        ];
        let mut rack = RackState::empty(RackKind::Instrument);
        rack.chains = vec![
            Chain {
                instrument: leaf(state.clone()),
                ..Chain::default()
            },
            Chain {
                instrument: Child {
                    kind: 4,
                    payload: Payload::Rack(Box::new(drum)),
                    ..Child::default()
                },
                ..Chain::default()
            },
        ];
        let (doc, reference) = ProjectDocument::new()
            .with_plugin_state(&rack.encode().unwrap())
            .unwrap();
        let doc = doc
            .with_manifest(json!({
                "formatVersion":39,
                "tracks":[{
                    "type":1, "instrument":{"kind":3,"state":reference},
                    "midiClips":[{"startBeat":0,"lengthBeats":4,"active":true,
                        "notes":[
                            {"pitch":60,"start":0,"length":2,"velocity":0.8},
                            {"pitch":61,"start":0,"length":2,"velocity":0.8}
                        ]}]
                }]
            }))
            .unwrap();
        let mut reference = rack.clone();
        reference.chains[0].instrument = Child::default();
        let Payload::Rack(drum) = &mut reference.chains[1].instrument.payload else {
            unreachable!()
        };
        drum.chains[0].instrument = Child::default();
        let reference = doc
            .with_replaced_plugin_state(
                doc.manifest()["tracks"][0]["instrument"]["state"].as_str(),
                &reference.encode().unwrap(),
                |manifest, state| manifest["tracks"][0]["instrument"]["state"] = json!(state),
            )
            .unwrap();
        let dry = Renderer::prepare(&reference, 48_000)
            .unwrap()
            .render(1024, 128)
            .unwrap();

        let mut session = ProjectSession::new(doc);
        let track = session.track_id(0).unwrap();
        let rack = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
        let addresses = [
            RackHostedAddress {
                drum: None,
                chain: 0,
                slot: None,
            },
            RackHostedAddress {
                drum: Some(1),
                chain: 0,
                slot: None,
            },
            RackHostedAddress {
                drum: Some(1),
                chain: 1,
                slot: Some(0),
            },
        ];
        let mut playback = Playback::default();
        let mut senders = Vec::new();
        let mut cancellations = Vec::new();
        let mut devices = Vec::new();
        for address in addresses {
            let edit = RackEdit::ActivateHostedChild {
                chain: address.chain,
                slot: address.slot,
                plugin_id: plugin,
            };
            let command = address.drum.map_or_else(
                || Command::EditRack {
                    rack,
                    edit: edit.clone(),
                },
                |outer_chain| Command::EditNestedDrumRack {
                    rack,
                    outer_chain,
                    edit: edit.clone(),
                },
            );
            session.apply(session.stamp(), &[command]).unwrap();
            let request = RackHostedRequest {
                stamp: session.stamp(),
                track,
                rack,
                rack_slot: None,
                address,
                plugin,
                enabled: true,
            };
            playback
                .set_rack_hosted(&session, request, Some(binary.clone()))
                .unwrap();
            let device = session.rack_hosted_id(rack, address).unwrap();
            devices.push(device);
            let binding = playback
                .hosted_plan(&session)
                .unwrap()
                .inserts
                .pop()
                .unwrap();
            assert_eq!(binding.is_instrument(), address.slot.is_none());
            let (sender, receiver) = mpsc::channel();
            let cancelled = Arc::new(AtomicBool::new(false));
            senders.push(sender);
            cancellations.push(Arc::clone(&cancelled));
            playback.hosted_loads.entries.push(Entry {
                binding,
                rate: 48_000,
                frames: 64,
                deadline: Instant::now(),
                phase: Phase::Preparing(Launch {
                    receiver,
                    cancel: CancelPreparation(cancelled),
                }),
            });
        }
        assert!(Renderer::prepare(session.document(), 48_000).is_err());
        let ctx = Context::default();
        let plan = playback.hosted_plan(&session).unwrap();
        let staged = playback.hosted_loads.stage_graph(&session, plan, true);
        let graph = prepare_graph(
            &ctx,
            &session,
            staged,
            48_000,
            Some(64),
            Vec::new(),
            GraphDestination::Publish {
                beat: 0.0,
                change: GraphChange::Edit,
            },
        )
        .unwrap();
        let (_, result) = graph.result.recv_timeout(Duration::from_secs(5)).unwrap();
        let (mut rendered, _) = result.unwrap();
        let actual = rendered.renderer.render(1024, 128).unwrap();
        assert!(dry.frames.iter().any(|frame| frame[0] != 0.0));
        assert_eq!(actual.frames, dry.frames);

        let stale = session.stamp();
        session
            .apply(
                stale,
                &[Command::EditRack {
                    rack,
                    edit: RackEdit::MoveChain { chain: 1, index: 0 },
                }],
            )
            .unwrap();
        assert_eq!(
            session.rack_hosted_id(
                rack,
                RackHostedAddress {
                    drum: Some(0),
                    ..addresses[1]
                }
            ),
            Some(devices[1])
        );
        assert_eq!(
            session.rack_hosted_id(
                rack,
                RackHostedAddress {
                    drum: Some(0),
                    ..addresses[2]
                }
            ),
            Some(devices[2])
        );
        let current = session.stamp();
        let manifest = session.document().manifest().clone();
        for (device, action, stamp) in [
            (devices[1], Action::GiveUp, stale),
            (devices[1], Action::KeepWaiting, current),
            (devices[0], Action::GiveUp, current),
        ] {
            playback.hosted_load_action(&ctx, &session, stamp, track, device, action);
        }
        let statuses = playback.hosted_loads.statuses(&session);
        assert!(matches!(statuses[&(track, devices[0])], Status::Failed(_)));
        assert!(matches!(statuses[&(track, devices[1])], Status::Loading));
        assert!(matches!(statuses[&(track, devices[2])], Status::TimedOut));
        assert!(cancellations[0].load(Ordering::Acquire));
        assert!(!cancellations[1].load(Ordering::Acquire));
        assert!(!cancellations[2].load(Ordering::Acquire));

        // The synthetic file is no plug-in, so a worker could only report that it failed.
        playback.hosted_load_action(&ctx, &session, current, track, devices[0], Action::Retry);
        assert!(matches!(
            playback.hosted_loads.statuses(&session)[&(track, devices[0])],
            Status::Loading
        ));
        assert_eq!(session.document().manifest(), &manifest);
        assert_eq!(
            session
                .hosted_rack_child(track, rack, devices[0], plugin)
                .unwrap()
                .state
                .as_ref(),
            state
        );
        drop(senders);
    }

    #[test]
    fn replacing_an_output_does_not_wait_for_an_unresponsive_attach() {
        let ctx = Context::default();
        let session = ProjectSession::new(ProjectDocument::new());
        let tempo = session.playback_tempo().unwrap();
        let target = stamp(&session);
        let mut playback = Playback::default();
        playback.connect_recording_test_clock(&session);
        queue_prepared_attach(&mut playback, &session);
        playback.poll_graph(&ctx, &session, &tempo, false);

        // A failed device no longer drives the old endpoint, even while it remains alive.
        let render = || Renderer::prepare(session.document(), 48_000).unwrap();
        let (mut stalled, _endpoint) = ndms_realtime::connect(render(), target);
        let request = stalled.request_hosted_attach(target).unwrap();
        let receipt = stalled.publish_hosted_attach(request, render()).unwrap();
        playback.hosted_install.as_mut().unwrap().0 = receipt.clone();
        playback.prepare_test_output(&ctx, &session, None).unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while playback.connecting_output() {
            playback.poll_graph(&ctx, &session, &tempo, false);
            assert!(
                Instant::now() < deadline,
                "replacement waited for the old device"
            );
            std::thread::yield_now();
        }
        assert!(playback.error.is_none(), "{:?}", playback.error);
        assert!(playback.hosted_install.is_none());
        assert_eq!(receipt.outcome(), None);
    }

    pub(in crate::playback) fn fail_sibling_load(playback: &mut Playback) {
        let _request = start_test_load(playback);
        playback.hosted_loads.entries.last_mut().unwrap().phase =
            Phase::Failed("Synthetic failure".into());
    }

    fn start_test_load(
        playback: &mut Playback,
    ) -> (mpsc::Sender<Result<Starting, String>>, Arc<AtomicBool>) {
        let (send, receiver) = mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        playback.hosted_loads.entries.push(Entry {
            binding: HostedBinding {
                track: None,
                slot: Some(0),
                owner: HostedOwner::Master(serde_json::from_value(json!(0)).unwrap()),
                id: PluginId::Vst2(42),
                state: None,
                rack: None,
                binary: None,
            },
            rate: 96_000,
            frames: 64,
            deadline: Instant::now() + LOAD_WAIT,
            phase: Phase::Preparing(Launch {
                receiver,
                cancel: CancelPreparation(cancelled.clone()),
            }),
        });
        (send, cancelled)
    }

    #[test]
    fn cancelling_or_failing_the_first_open_retires_only_its_unfinished_loads() {
        let ctx = Context::default();
        let session = ProjectSession::new(ProjectDocument::new());
        let tempo = session.playback_tempo().unwrap();
        for cancel in [false, true] {
            let mut playback = Playback::default();
            playback.prepare_test_output(&ctx, &session, None).unwrap();
            let (_send, cancelled) = start_test_load(&mut playback);
            if cancel {
                playback.stop();
            } else {
                playback.pending.as_mut().unwrap().result = mpsc::channel().1;
                playback.poll_graph(&ctx, &session, &tempo, false);
                assert!(playback.error.is_some());
            }
            assert!(playback.pending.is_none());
            assert!(playback.hosted_loads.is_empty());
            assert!(cancelled.load(Ordering::Acquire));
        }
    }

    #[test]
    fn newer_graph_retains_its_own_loads_until_publication() {
        let ctx = Context::default();
        let session = ProjectSession::new(ProjectDocument::new());
        let mut playback = Playback::default();
        playback.connect_recording_test_clock(&session);
        playback.prepare_test_output(&ctx, &session, None).unwrap();
        // The new stream cannot use the installed stream's rate or frames for reconciliation.
        let (_send, cancelled) = start_test_load(&mut playback);
        playback.poll_hosted_loads(&ctx, &session, false);
        assert!(!cancelled.load(Ordering::Acquire));
        playback.pending = None;
        playback.poll_hosted_loads(&ctx, &session, false);
        assert!(cancelled.load(Ordering::Acquire));
    }

    fn queue_prepared_attach(playback: &mut Playback, session: &ProjectSession) {
        let target = stamp(session);
        let output = playback.output.as_mut().unwrap();
        let attach = output.control().request_hosted_attach(target).unwrap();
        let renderer = Renderer::prepare(session.document(), output.sample_rate()).unwrap();
        let (sender, result) = mpsc::channel();
        sender
            .send((
                target,
                Ok((
                    PreparedGraph {
                        renderer,
                        workers: Vec::new(),
                    },
                    None,
                )),
            ))
            .unwrap();
        playback.pending = Some(GraphRequest {
            result,
            mosaic: Default::default(),
            target,
            source: Arc::new(super::super::GraphSource::new(
                session,
                session.document().clone(),
            )),
            destination: GraphDestination::Publish {
                beat: 0.0,
                change: GraphChange::Edit,
            },
            hosted_attach: Some(attach),
            _cancel: CancelPreparation(Arc::default()),
        });
    }

    #[test]
    fn hosted_approval_keeps_the_live_graph_until_the_callback_accepts_its_replacement() {
        let ctx = Context::default();
        let session = ProjectSession::new(ProjectDocument::new());
        let tempo = session.playback_tempo().unwrap();
        let mut playback = Playback::default();
        playback.connect_recording_test_clock(&session);
        playback.hosted_approved(&ctx, &session);
        assert!(playback.pending.is_none());
        let before = playback.stereo.clone();
        queue_prepared_attach(&mut playback, &session);
        playback.poll_graph(&ctx, &session, &tempo, false);
        let (_, candidate) = playback.hosted_install.as_ref().unwrap();
        let next = candidate.stereo.as_ref().unwrap().1.clone();
        assert_eq!(playback.stereo.is_some(), before.is_some());
        if let Some((_, old)) = before {
            assert!(Arc::ptr_eq(&old, &playback.stereo.as_ref().unwrap().1));
            assert!(!Arc::ptr_eq(&old, &next));
        }
        let deadline = Instant::now() + Duration::from_secs(3);
        while playback.hosted_install.is_some() {
            playback.poll_graph(&ctx, &session, &tempo, false);
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        assert!(playback.error.is_none(), "{:?}", playback.error);
        assert!(Arc::ptr_eq(&next, &playback.stereo.as_ref().unwrap().1));
    }

    #[test]
    fn prepared_hosted_attach_waits_for_recording_and_resumes_on_the_same_output() {
        let ctx = Context::default();
        let mut session = ProjectSession::new(ProjectDocument::new());
        let tempo = session.playback_tempo().unwrap();
        let target = stamp(&session);
        let mut playback = Playback::default();
        playback.connect_recording_test_clock(&session);
        queue_prepared_attach(&mut playback, &session);

        playback.allow_external_midi(Some((target.generation, 999)));

        playback.tick(
            &ctx,
            &mut session,
            &tempo,
            16.0,
            RecordingActivity {
                transport: true,
                strata: false,
            },
            |_| {},
        );
        assert!(
            playback.pending.is_some(),
            "transport is still held for recording"
        );
        let pass = playback.capture_active_session_slots().unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            playback.tick(&ctx, &mut session, &tempo, 16.0, Default::default(), |_| {});
            assert!(playback.pending.is_some(), "the Session pass is still live");
            assert!(playback.error.is_none());
            if let Some(event) = playback.recording_session_event() {
                assert!(matches!(
                    event.kind,
                    ndms_realtime::SessionEventKind::PassStarted { request, .. } if request == pass.id()
                ));
                break;
            }
            assert!(Instant::now() < deadline, "Session pass did not start");
            std::thread::sleep(Duration::from_millis(1));
        }

        drop(pass);
        playback.tick(&ctx, &mut session, &tempo, 16.0, Default::default(), |_| {});
        assert!(playback.pending.is_none());
        assert!(
            playback.external_midi.graph_dirty,
            "a hosted attach must leave a separately requested MIDI route change pending"
        );
        assert!(playback.error.is_none());
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if let Some(event) = playback.recording_session_event() {
                assert!(matches!(
                    event.kind,
                    ndms_realtime::SessionEventKind::GraphReplaced { next, .. } if next == target
                ));
                break;
            }
            assert!(
                Instant::now() < deadline,
                "the deferred graph did not reach the callback"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn prepared_hosted_attach_waits_during_a_strata_take() {
        use crate::devices_editor::{EffectRequest, EffectTarget};

        let ctx = Context::default();
        let mut app = crate::Desktop::empty(None, vec![]);
        let document = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39,
                "transport": {"bpm": 120},
                "tracks": [{
                    "type": 1, "instrument": {"kind": 0},
                    "devices": [{"builtinKind": 15, "params": [100, 0, 1, 0, 0, 0, 0, 0]}],
                    "midiClips": [{"startBeat": 0, "lengthBeats": 64, "notes": [
                        {"pitch": 60, "start": 0, "length": 32, "velocity": 0.8}
                    ]}]
                }]
            }))
            .unwrap();
        app.workspace = Some(crate::Workspace::new(document, &ctx, false));
        let session = &app.workspace.as_ref().unwrap().session;
        let track = session.track_id(0).unwrap();
        let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
        let checked = session.stamp();
        app.playback
            .prepare_test_output(&ctx, session, Some(0.0))
            .unwrap();
        let wait = |app: &mut crate::Desktop, ready: &dyn Fn(&crate::Desktop) -> bool| {
            let deadline = Instant::now() + Duration::from_secs(3);
            loop {
                app.tick(&ctx);
                assert!(app.playback.error.is_none(), "{:?}", app.playback.error);
                if ready(app) {
                    break;
                }
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(2));
            }
        };
        wait(&mut app, &|app| {
            let session = &app.workspace.as_ref().unwrap().session;
            app.playback.playing
                && app.playback.beat > 0.0
                && app.playback.device_meters(session).is_some()
        });
        let strata = |id| EffectTarget {
            stamp: checked,
            track,
            device,
            slot: 0,
            request: EffectRequest::DeviceAction(ndms_effects::DeviceAction {
                id,
                index: 0,
                value: 0.0,
            }),
        };
        app.card_request(&ctx, strata(0)).unwrap();
        wait(&mut app, &|app| {
            let session = &app.workspace.as_ref().unwrap().session;
            app.playback.studio_requests.is_empty()
                && app
                    .playback
                    .device_meters(session)
                    .and_then(|m| m.effect(session, track, 0)?.1.strata_status())
                    .is_some_and(|status| status.recording)
        });
        assert!(app.strata_busy());
        assert!(!app.recording.holds_transport());
        let session = &app.workspace.as_ref().unwrap().session;
        queue_prepared_attach(&mut app.playback, session);
        app.tick(&ctx);
        assert!(
            app.playback.pending.is_some(),
            "attach replaced the graph during a Strata take"
        );
        assert!(app.strata_busy());
        std::thread::sleep(Duration::from_millis(60));
        app.card_request(&ctx, strata(2)).unwrap();
        wait(&mut app, &|app| !app.strata_busy());
        let session = &app.workspace.as_ref().unwrap().session;
        assert!(session.strata_state(device).unwrap().is_some());
    }

    #[test]
    fn ready_hosted_load_stays_deferred_across_a_session_gates_edit() {
        let ctx = Context::default();
        let plugin = PluginId::AppleLowPass;
        let mut manifest = json!({
            "formatVersion": 39,
            "tracks": [{"type": 0, "devices": [{"builtinKind": -1, "pluginId": plugin}]}],
        });
        let mut session = ProjectSession::new(
            ProjectDocument::new()
                .with_manifest(manifest.clone())
                .unwrap(),
        );
        let track = session.track_id(0).unwrap();
        let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
        let mut playback = Playback::default();
        playback
            .approve_hosted(
                &session,
                crate::devices_editor::HostedApproval {
                    stamp: session.stamp(),
                    track,
                    device,
                    plugin_id: plugin,
                    binary: None,
                },
            )
            .unwrap();
        let target = stamp(&session);
        let negotiation = Output::negotiate_silent();
        let config = negotiation.config().clone();
        manifest["tracks"][0]["devices"][0]["bypassed"] = json!(true);
        let dry = ProjectDocument::new().with_manifest(manifest).unwrap();
        let renderer = Renderer::prepare(&dry, config.sample_rate).unwrap();
        playback.output = Some(negotiation.open_prepared(renderer, target).unwrap());
        playback.graph_target = Some(target);

        let missing_worker = tempfile::tempdir().unwrap();
        let (host, effect) = ndms_plugins::start_playback(PlaybackConfig {
            worker: missing_worker.path().join("absent-worker"),
            id: plugin,
            sample_rate: config.sample_rate,
            initial_state: None,
            timeout: Duration::from_millis(20),
        })
        .unwrap();
        let binding = playback.hosted_plan(&session).unwrap().inserts.remove(0);
        playback.hosted_loads.entries.push(Entry {
            binding: binding.clone(),
            rate: config.sample_rate,
            frames: config.buffer_frames.unwrap() as usize,
            deadline: Instant::now() + LOAD_WAIT,
            phase: Phase::Ready(Box::new(Ready {
                binding,
                host,
                effect,
                info: PluginInfo {
                    descriptor: ndms_plugins::PluginDescriptor {
                        sidechain: None,
                        instrument: false,
                        id: plugin,
                        name: "Synthetic".into(),
                        vendor: None,
                        category: None,
                        version: 0,
                    },
                    sample_rate: f64::from(config.sample_rate),
                    latency_frames: 0,
                    parameter_timing: ndms_plugins::ParameterTiming::BlockStart,
                    supports_offline_info: false,
                    instrument: false,
                    parameters: vec![],
                },
            })),
        });

        let tempo = session.playback_tempo().unwrap();
        playback.tick(
            &ctx,
            &mut session,
            &tempo,
            16.0,
            RecordingActivity {
                transport: false,
                strata: true,
            },
            |_| {},
        );
        playback.tick(
            &ctx,
            &mut session,
            &tempo,
            16.0,
            RecordingActivity {
                transport: false,
                strata: true,
            },
            |_| {},
        );
        assert!(
            playback.pending.is_none(),
            "a ready load scheduled during Strata capture"
        );

        let _pass = playback.capture_active_session_slots().unwrap();
        session
            .apply(
                session.stamp(),
                &[ndms_session::Command::SetMute { track, value: true }],
            )
            .unwrap();
        playback.update_graph_for_change(&ctx, &session, GraphChange::Edit);
        let deadline = Instant::now() + Duration::from_secs(3);
        let target = stamp(&session);
        loop {
            playback.tick(
                &ctx,
                &mut session,
                &tempo,
                16.0,
                RecordingActivity {
                    transport: true,
                    strata: false,
                },
                |_| {},
            );
            assert!(playback.error.is_none(), "{:?}", playback.error);
            if playback
                .snapshot
                .is_some_and(|snapshot| snapshot.stamp == target)
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "Session gates did not reach the callback"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(playback.snapshot.unwrap().hosted_insert_count, 0);
        assert!(matches!(
            playback.hosted_loads.entries[0].phase,
            Phase::Ready(_)
        ));
    }

    #[test]
    fn folding_during_hosted_attach_keeps_the_pending_graph_and_held_note() {
        let ctx = Context::default();
        let document = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39,
                "tracks": [{"type": 1, "instrument": {"kind": 0}, "devices": [{"builtinKind": 4}]}]
            }))
            .unwrap();
        let mut app = Desktop::empty(None, Vec::new());
        app.workspace = Some(Workspace::new(document.clone(), &ctx, false));
        let session = &app.workspace.as_ref().unwrap().session;
        let original = stamp(session);
        let device = session
            .device_id_at_track_index(0, DeviceKind::Audio, 0)
            .unwrap();
        app.playback.connect_recording_test_clock(session);
        app.playback.play_recording_test_clock();
        let source = app.playback.published.clone().unwrap();
        let stage_attach = |playback: &mut Playback, target| {
            let output = playback.output.as_mut().unwrap();
            let request = output.control().request_hosted_attach(target).unwrap();
            let renderer = Renderer::prepare(&document, output.sample_rate()).unwrap();
            let (sender, result) = mpsc::channel();
            playback.pending = Some(GraphRequest {
                result,
                mosaic: Default::default(),
                target,
                source: Arc::clone(&source),
                destination: GraphDestination::Publish {
                    beat: 0.0,
                    change: GraphChange::Edit,
                },
                hosted_attach: Some(request),
                _cancel: CancelPreparation(Arc::default()),
            });
            (
                sender,
                (
                    target,
                    Ok((
                        PreparedGraph {
                            renderer,
                            workers: Vec::new(),
                        },
                        None,
                    )),
                ),
            )
        };
        let (sender, prepared) = stage_attach(&mut app.playback, original);
        let plugin = PluginId::Vst2(42);
        app.playback.hosted_loads.entries.push(Entry {
            binding: HostedBinding {
                track: None,
                slot: Some(0),
                owner: HostedOwner::Master(device),
                id: plugin,
                state: None,
                rack: None,
                binary: None,
            },
            rate: 48_000,
            frames: 64,
            deadline: Instant::now() + LOAD_WAIT,
            phase: Phase::Submitted(original),
        });

        let pitch = 60;
        let held = 1u128 << pitch;
        let playback = &mut app.playback;
        let control = playback.output.as_mut().unwrap().control();
        control
            .enqueue_live_midi(
                original,
                &[LiveMidiEvent::new(MidiEvent {
                    frame_offset: 0,
                    track: 0,
                    role: 0,
                    channel: 0,
                    kind: MidiEventKind::NoteOn {
                        note_id: 1,
                        pitch,
                        velocity: 0.8,
                    },
                })],
            )
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while control.pressed_pitches(original, 0) != held {
            assert!(
                Instant::now() < deadline,
                "the live note never reached playback"
            );
            std::thread::sleep(Duration::from_millis(1));
        }

        for action in [
            DesktopAction::Commands(vec![Command::SetDeviceFolded {
                device,
                folded: true,
            }]),
            DesktopAction::Undo,
            DesktopAction::Redo,
        ] {
            app.dispatch(action, &ctx);
            let target = stamp(&app.workspace.as_ref().unwrap().session);
            let control = app.playback.output.as_mut().unwrap().control();
            assert_eq!(
                control.requested_stamp(),
                target,
                "fold must update the live graph immediately"
            );
            assert_eq!(control.pressed_pitches(target, 0), held);
            assert!(
                matches!(app.playback.hosted_loads.entries[0].phase, Phase::Submitted(at) if at == target)
            );
        }

        let workspace = app.workspace.as_mut().unwrap();
        let previous = stamp(&workspace.session);
        let track = workspace.session.track_id(0).unwrap();
        workspace
            .session
            .apply(
                workspace.session.stamp(),
                &[Command::RenameTrack {
                    track,
                    name: "Renamed".into(),
                }],
            )
            .unwrap();
        let target = stamp(&workspace.session);
        app.playback.pending.as_mut().unwrap().target = target;
        app.playback.graph_target = Some(target);
        sender.send(prepared).unwrap();
        app.playback
            .poll_graph(&ctx, &workspace.session, &workspace.song.tempo, false);
        assert!(app.playback.pending.is_some());
        assert_eq!(app.playback.error, None);

        app.playback
            .output
            .as_mut()
            .unwrap()
            .control()
            .publish_applied_revision(target)
            .unwrap();
        assert_ne!(target, previous);
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            app.playback
                .poll_graph(&ctx, &workspace.session, &workspace.song.tempo, false);
            if let Some(event) = app.playback.recording_session_event() {
                assert!(
                    matches!(event.kind, ndms_realtime::SessionEventKind::GraphReplaced { next, .. } if next == target)
                );
                break;
            }
            assert!(
                Instant::now() < deadline,
                "rebased attachment did not reach the callback"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        let control = app.playback.output.as_mut().unwrap().control();
        while control.pressed_pitches(target, 0) != held {
            assert!(Instant::now() < deadline, "attachment lost the held note");
            std::thread::sleep(Duration::from_millis(1));
        }

        let (stale_sender, stale_graph) = stage_attach(&mut app.playback, target);
        app.dispatch(
            DesktopAction::Commands(vec![Command::SetDeviceParameter {
                device,
                index: 0,
                value: -18.0,
            }]),
            &ctx,
        );
        assert!(
            stale_sender.send(stale_graph).is_err(),
            "a routing edit must supersede the old attachment"
        );
        let edited = stamp(&app.workspace.as_ref().unwrap().session);
        super::super::tempo_recording_tests::await_clock(&mut app, &ctx, |snapshot| {
            snapshot.stamp == edited
        });
    }

    #[test]
    fn master_load_actions_only_target_the_displayed_slot_and_plugin() {
        let first = PluginId::Vst2(24);
        let second = PluginId::Vst2(42);
        let session = ProjectSession::new(
            ProjectDocument::new()
                .with_manifest(json!({
                    "formatVersion": 39,
                    "master": {"devices": [
                        {"builtinKind": -1, "pluginId": first.to_string(), "bypassed": false},
                        {"builtinKind": -1, "pluginId": second.to_string(), "bypassed": false}
                    ]}
                }))
                .unwrap(),
        );
        let mut loads = Loads::default();
        let mut senders = Vec::new();
        for (slot, id) in [first, second].into_iter().enumerate() {
            let (sender, receiver) = mpsc::channel();
            senders.push(sender);
            loads.entries.push(Entry {
                binding: HostedBinding {
                    track: None,
                    slot: Some(slot),
                    owner: HostedOwner::Master(session.master_audio_device_id(slot).unwrap()),
                    id,
                    state: None,
                    rack: None,
                    binary: None,
                },
                rate: 48_000,
                frames: 64,
                deadline: Instant::now() - LOAD_WAIT,
                phase: Phase::Preparing(Launch {
                    receiver,
                    cancel: CancelPreparation(Arc::default()),
                }),
            });
        }
        let ctx = Context::default();
        assert!(matches!(
            loads.master_status(&session, 1, second),
            Some(Status::TimedOut)
        ));
        loads.act(
            &ctx,
            &session,
            HostedOwner::Master(session.master_audio_device_id(1).unwrap()),
            Some(first),
            Action::GiveUp,
        );
        assert!(loads.master_status(&session, 1, first).is_none());
        assert!(matches!(
            loads.master_status(&session, 1, second),
            Some(Status::TimedOut)
        ));
        loads.act(
            &ctx,
            &session,
            HostedOwner::Master(session.master_audio_device_id(1).unwrap()),
            Some(second),
            Action::GiveUp,
        );
        assert!(matches!(
            loads.master_status(&session, 1, second),
            Some(Status::Failed(_))
        ));
        assert!(matches!(
            loads.master_status(&session, 0, first),
            Some(Status::TimedOut)
        ));
    }

    #[test]
    fn pending_hosted_effect_is_dry_and_pending_instrument_is_silent() {
        let notes = json!([{"startBeat":0,"lengthBeats":4,"active":true,
            "notes":[{"pitch":60,"start":0,"length":2,"velocity":0.8}]}]);
        let effect = PluginId::AppleLowPass;
        let instrument = PluginId::Vst3(*b"NDMSTESTNOTEV3T1");
        let original = json!({
            "formatVersion":39,
            "tracks":[
                {"type":1, "instrument":{"kind":18}, "midiClips":notes.clone(),
                 "devices":[{"builtinKind":-1,"pluginId":effect.to_string(),"bypassed":false}]},
                {"type":1, "instrument":{"kind":-1,"pluginId":instrument.to_string(),
                 "bypassed":false}, "midiClips":notes}
            ]
        });
        let doc = ProjectDocument::new()
            .with_manifest(original.clone())
            .unwrap();
        let session = ProjectSession::new(doc);
        let saved = session.document().manifest().clone();
        let mut playback = Playback::default();
        let approvals = [
            (0, DeviceKind::Audio, Some(0), effect),
            (1, DeviceKind::Instrument, None, instrument),
        ];
        let mut inserts = Vec::new();
        for (index, kind, slot, id) in approvals {
            let track = session.track_id(index).unwrap();
            let device = session.device_id(track, kind, 0).unwrap();
            inserts.push(HostedBinding {
                track: Some(index),
                slot,
                owner: HostedOwner::Track { track, device },
                id,
                state: None,
                rack: None,
                binary: None,
            });
        }
        let plan = HostedPlan {
            inserts: inserts.clone(),
            custom: Default::default(),
            policy: StreamingPolicy::Memory,
            warps: Default::default(),
            lookahead: None,
            render_threads: Default::default(),
        };
        let mut pending_senders = Vec::new();
        for binding in inserts {
            let (sender, receiver) = mpsc::channel();
            pending_senders.push(sender);
            playback.hosted_loads.entries.push(Entry {
                binding,
                rate: 48_000,
                frames: 64,
                deadline: Instant::now() + LOAD_WAIT,
                phase: Phase::Preparing(Launch {
                    receiver,
                    cancel: CancelPreparation(Arc::default()),
                }),
            });
        }
        let ctx = Context::default();
        let plan = playback.hosted_loads.stage_graph(&session, plan, true);
        let job = prepare_graph(
            &ctx,
            &session,
            plan,
            48_000,
            Some(64),
            Vec::new(),
            GraphDestination::Publish {
                beat: 0.0,
                change: GraphChange::Edit,
            },
        )
        .unwrap();
        let (_, result) = job.result.recv_timeout(Duration::from_secs(5)).unwrap();
        let (mut rendered, _observer) = result.unwrap();
        assert!(rendered.workers.is_empty());
        let mut expected = original.clone();
        expected["tracks"][0]["devices"] = json!([]);
        expected["tracks"][1]["instrument"] = json!({"kind":-2});
        let reference = ProjectDocument::new().with_manifest(expected).unwrap();
        let dry = Renderer::prepare(&reference, 48_000)
            .unwrap()
            .render(1024, 128)
            .unwrap();
        let mut actual = Vec::new();
        for _ in 0..8 {
            let mut block = [[0.0; 2]; 128];
            let mut tap = [[1.0; 2]; 128];
            rendered
                .renderer
                .process_track_tap(&mut block, 1, &mut tap)
                .unwrap();
            assert_eq!(tap, [[0.0; 2]; 128]);
            actual.extend(block);
        }
        assert!(dry.frames.iter().any(|frame| frame[0] != 0.0));
        assert_eq!(actual, dry.frames);
        assert_eq!(session.document().manifest(), &saved);
    }
}
