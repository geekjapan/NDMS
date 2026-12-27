// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::{HashMap, HashSet};
#[cfg(target_os = "macos")]
use std::ffi::{CStr, c_char};
use std::path::Path;
#[cfg(unix)]
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
#[cfg(target_os = "macos")]
use std::sync::{Arc, Mutex, Weak};
use std::thread;
use std::time::{Duration, Instant};
#[cfg(unix)]
use std::{
    fs::{self, Metadata},
    os::unix::fs::MetadataExt,
};

use ndms_engine::custom::CustomPrograms;
use ndms_engine::{
    HostedOfflineRenderer, NodeId, PreparedOfflineHostedInsert, PreparedOfflineRackEffect,
    PreparedOfflineRackInstrument, StreamingPolicy,
};
use ndms_plugins::{PluginError, PluginHost, PluginId, PluginState};
use ndms_project::ProjectDocument;
use ndms_racks::{HostedEffectAddress, HostedInstrumentAddress, links::LinkOwner};
use serde_json::{Value, json};

use crate::plugin_editor::{self, EditorLease};
use crate::state::{Engine, MASTER_TRACK_ID};
use crate::tracks::identity::RoutingIdentities;
use crate::{NotaEngine, NotaResult, access, change};

mod live;
pub(super) use live::{LiveStart, parse_live_state};

pub(super) const STOCK_ID: &str = "au:aufx:lpas:appl";
const TIMEOUT: Duration = Duration::from_secs(30);
const CONTROL_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_NODES: usize = 8;
static ACTIVE_STARTS: AtomicUsize = AtomicUsize::new(0);

struct StartPermit;

impl StartPermit {
    fn reserve() -> Result<Self, NotaResult> {
        ACTIVE_STARTS
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |count| {
                (count < MAX_NODES).then_some(count + 1)
            })
            .map(|_| Self)
            .map_err(|_| NotaResult::InvalidArg)
    }
}

impl Drop for StartPermit {
    fn drop(&mut self) {
        ACTIVE_STARTS.fetch_sub(1, Ordering::Release);
    }
}

#[derive(Clone)]
pub(super) struct TrustedWorker {
    #[cfg(unix)]
    path: PathBuf,
    #[cfg(unix)]
    stamp: [u64; 7],
    #[cfg(windows)]
    executable: ndms_plugins::WorkerExecutable,
}

impl TrustedWorker {
    #[cfg(unix)]
    pub(super) fn new(path: &Path) -> Result<Self, NotaResult> {
        if !path.is_absolute() {
            return Err(NotaResult::InvalidArg);
        }
        let path = path.canonicalize().map_err(|_| NotaResult::InvalidArg)?;
        let stamp = Self::stamp(&path)?;
        Ok(Self { path, stamp })
    }

    #[cfg(unix)]
    fn stamp(path: &Path) -> Result<[u64; 7], NotaResult> {
        let meta: Metadata = fs::symlink_metadata(path).map_err(|_| NotaResult::InvalidArg)?;
        if !meta.is_file() || meta.mode() & 0o111 == 0 || meta.mode() & 0o022 != 0 {
            return Err(NotaResult::InvalidArg);
        }
        Ok([
            meta.dev() as u64,
            meta.ino() as u64,
            meta.size(),
            meta.mtime() as u64,
            meta.mtime_nsec() as u64,
            meta.ctime() as u64,
            meta.ctime_nsec() as u64,
        ])
    }

    #[cfg(windows)]
    pub(super) fn new(path: &Path) -> Result<Self, NotaResult> {
        Ok(Self {
            executable: ndms_plugins::WorkerExecutable::new(path)
                .map_err(|_| NotaResult::InvalidArg)?,
        })
    }

    pub(super) fn check(&self) -> bool {
        #[cfg(unix)]
        return Self::stamp(&self.path).is_ok_and(|stamp| stamp == self.stamp);
        #[cfg(windows)]
        return self.executable.check().is_ok();
    }

    pub(super) fn verified_path(&self) -> Result<&Path, PluginError> {
        #[cfg(unix)]
        {
            if !self.check() {
                return Err(PluginError::InvalidRequest(
                    "approved host executable changed",
                ));
            }
            Ok(&self.path)
        }
        #[cfg(windows)]
        {
            self.executable.check()?;
            Ok(self.executable.path())
        }
    }

    pub(super) fn open_binary(
        &self,
        id: PluginId,
        approval: &ndms_plugins::ApprovedBinary,
        rate: u32,
        timeout: Duration,
        editor: bool,
    ) -> Result<PluginHost, PluginError> {
        let path = self.verified_path()?;
        if editor {
            PluginHost::open_binary_for_editor(path, id, approval, rate, timeout)
        } else {
            PluginHost::open_binary(path, id, approval, rate, timeout)
        }
    }

    fn open(&self, rate: u32, timeout: Duration) -> Result<PluginHost, PluginError> {
        #[cfg(windows)]
        {
            let _ = (rate, timeout);
            Err(PluginError::UnsupportedId(STOCK_ID.into()))
        }
        #[cfg(unix)]
        if !self.check() {
            return Err(PluginError::InvalidRequest(
                "approved host executable changed",
            ));
        }
        #[cfg(unix)]
        PluginHost::open(&self.path, PluginId::AppleLowPass, rate, timeout)
    }
}

#[cfg(target_os = "macos")]
static DIAGNOSTIC_WORKER: Mutex<Option<(Weak<()>, TrustedWorker)>> = Mutex::new(None);

#[cfg(target_os = "macos")]
pub(crate) fn stock_diagnostic_host(catalog_index: i32) -> Option<PluginHost> {
    let entry = super::catalog::entry(catalog_index)?;
    if entry.instrument || entry.identifier != STOCK_ID {
        return None;
    }
    let lock = DIAGNOSTIC_WORKER.lock().ok()?;
    let (authorization, worker) = lock.as_ref()?;
    let _approval = authorization.upgrade()?;
    let worker = worker.clone();
    drop(lock);
    worker.open(48_000, CONTROL_TIMEOUT).ok()
}

type OpenResult = Result<PluginHost, PluginError>;

enum State {
    Waiting,
    Loading {
        receiver: Receiver<OpenResult>,
        deadline: Instant,
    },
    Ready(Box<PluginHost>),
    Failed {
        reason: i32,
        detail: String,
    },
}

struct Instance {
    state: State,
    worker: TrustedWorker,
    sample_rate: u32,
    name: String,
    editor_open: bool,
    editor_keys: EditorLease,
    pending_state: Option<PluginState>,
}

impl Instance {
    fn start(&mut self) -> Result<(), NotaResult> {
        let permit = StartPermit::reserve()?;
        let (sender, receiver) = mpsc::sync_channel(1);
        let worker = self.worker.clone();
        let rate = self.sample_rate;
        thread::Builder::new()
            .name("ndms-abi-stock-load".into())
            .spawn(move || {
                let _permit = permit;
                let _ = sender.send(worker.open(rate, TIMEOUT));
            })
            .map_err(|_| NotaResult::Unknown)?;
        self.state = State::Loading {
            receiver,
            deadline: Instant::now() + TIMEOUT,
        };
        self.editor_open = false;
        Ok(())
    }

    fn service_editor(&mut self, claims: &[i32]) -> Result<bool, PluginError> {
        let State::Ready(host) = &mut self.state else {
            return Ok(false);
        };
        let (window, events) = host.service_editor(claims)?;
        self.editor_keys.deliver(events);
        if window.is_none() {
            self.editor_keys.release();
        }
        let changed = self.editor_open != window.is_some();
        self.editor_open = window.is_some();
        Ok(changed)
    }

    fn editor_fault(&mut self, error: PluginError) {
        self.editor_keys.release();
        self.editor_open = false;
        self.state = State::Failed {
            reason: 6,
            detail: error.to_string(),
        };
    }

    fn state(&self) -> (i32, i32, &str) {
        match &self.state {
            State::Waiting => (1, 1, &self.name),
            State::Loading { deadline, .. } if Instant::now() >= *deadline => (3, 2, &self.name),
            State::Loading { .. } => (2, 0, ""),
            State::Ready(_) => (0, 0, ""),
            State::Failed { reason, detail } => (4, *reason, detail),
        }
    }
}

struct Offline {
    renderer: HostedOfflineRenderer,
    revision: u64,
    rate: u32,
}

#[derive(Default)]
pub(crate) struct Runtime {
    worker: Option<TrustedWorker>,
    #[cfg(target_os = "macos")]
    diagnostic_approval: Option<Arc<()>>,
    nodes: HashMap<u64, Instance>,
    sleep: HashMap<u64, bool>,
    offline: Option<Offline>,
    rack_control: Option<RackControl>,
    pub(super) rack_editors: super::rack_editor::Editors,
    pub(super) rack_instrument: super::rack_instrument::Permission<true>,
    pub(super) rack_effect: super::rack_instrument::Permission<false>,
}

struct RackControl {
    id: u64,
    rate: u32,
    state: Vec<u8>,
    plugin: PluginHost,
}

fn rack_keys<'a>(
    routing: &'a RoutingIdentities,
    tracks: &'a [i32],
    plugin: &'a str,
) -> impl Iterator<Item = (NodeId, i32, i32, i32)> + 'a {
    std::iter::once((NodeId::Master, MASTER_TRACK_ID))
        .chain(
            tracks
                .iter()
                .copied()
                .enumerate()
                .map(|(ordinal, id)| (NodeId::Track(ordinal), id)),
        )
        .flat_map(move |(node, track)| {
            routing
                .rack_plugin_effects(track, plugin)
                .map(move |(host, chain, slot)| (node, host, chain, slot))
        })
}

fn instrument_rack_keys<'a>(
    routing: &'a RoutingIdentities,
    tracks: &'a [i32],
    plugin: &'a str,
) -> impl Iterator<Item = (usize, i32, i32)> + 'a {
    tracks
        .iter()
        .copied()
        .enumerate()
        .flat_map(|(ordinal, track)| {
            routing
                .rack_plugin_instruments(track, plugin)
                .map(move |(host, chain)| (ordinal, host, chain))
        })
}

fn keys(
    doc: &ProjectDocument,
    routing: &RoutingIdentities,
    tracks: &[i32],
) -> impl Iterator<Item = (u64, NodeId, usize)> {
    let manifest = doc.manifest();
    let tracks = tracks
        .iter()
        .copied()
        .enumerate()
        .map(|(index, track)| (track, NodeId::Track(index), &manifest["tracks"][index]));
    std::iter::once((MASTER_TRACK_ID, NodeId::Master, &manifest["master"]))
        .chain(tracks)
        .flat_map(move |(track, node, owner)| {
            owner["devices"]
                .as_array()
                .into_iter()
                .flatten()
                .enumerate()
                .filter(|(_, device)| is_stock(device))
                .filter_map(move |(slot, _)| {
                    let id = routing.query(track, -1, -1, 1, i32::try_from(slot).ok()?)?;
                    Some((id, node, slot))
                })
        })
}

fn is_stock(device: &Value) -> bool {
    device["builtinKind"].as_i64() == Some(-1) && device["pluginId"].as_str() == Some(STOCK_ID)
}

fn slot(doc: &Value, node: NodeId, slot: usize) -> &Value {
    match node {
        NodeId::Master => &doc["master"]["devices"][slot],
        NodeId::Track(track) => &doc["tracks"][track]["devices"][slot],
    }
}

fn bypass(doc: &mut Value, node: NodeId, slot: usize) {
    let row = match node {
        NodeId::Master => &mut doc["master"]["devices"][slot],
        NodeId::Track(track) => &mut doc["tracks"][track]["devices"][slot],
    };
    row["bypassed"] = json!(true);
}

impl Runtime {
    pub(crate) fn has_nodes(&self) -> bool {
        !self.nodes.is_empty()
    }

    pub(crate) fn has_approved_hosts(&self) -> bool {
        self.has_nodes()
            || self.rack_effect_ids().next().is_some()
            || self.rack_instrument.id().is_some()
    }

    pub(crate) fn has_current_nodes(
        &self,
        document: &ProjectDocument,
        routing: &RoutingIdentities,
        tracks: &[i32],
    ) -> bool {
        keys(document, routing, tracks).any(|(id, _, _)| self.nodes.contains_key(&id))
            || self
                .rack_effect_ids()
                .any(|id| rack_keys(routing, tracks, &id.to_string()).next().is_some())
            || self.rack_instrument.id().is_some_and(|id| {
                instrument_rack_keys(routing, tracks, &id.to_string())
                    .next()
                    .is_some()
            })
    }

    pub(crate) fn open_rack_instrument(
        &self,
        id: PluginId,
        rate: u32,
        state: &[u8],
    ) -> Result<PluginHost, NotaResult> {
        self.rack_instrument.open(id, rate, state, false)
    }

    pub(crate) fn rack_instrument_control(
        &mut self,
        id: u64,
        plugin: PluginId,
        bytes: &[u8],
        rate: u32,
    ) -> Result<&mut PluginHost, NotaResult> {
        if self.rack_instrument.id() != Some(plugin) {
            return Err(NotaResult::InvalidArg);
        }
        if self.rack_control.as_ref().is_none_or(|control| {
            control.id != id || control.rate != rate || control.state != bytes
        }) {
            self.rack_control = Some(RackControl {
                id,
                rate,
                state: bytes.to_vec(),
                plugin: self.open_rack_instrument(plugin, rate, bytes)?,
            });
        }
        Ok(&mut self
            .rack_control
            .as_mut()
            .expect("opened rack control")
            .plugin)
    }

    pub(super) fn revoke_rack_instrument(&mut self) {
        self.rack_instrument = super::rack_instrument::Permission::default();
        self.refresh_rack_instrument();
    }

    pub(super) fn refresh_rack_instrument(&mut self) {
        self.rack_editors.discard_instruments();
        self.rack_control = None;
        self.invalidate();
    }

    fn prepare_rack_instruments<T>(
        &self,
        document: &ProjectDocument,
        routing: &RoutingIdentities,
        tracks: &[i32],
        mut prepare: impl FnMut(
            usize,
            HostedInstrumentAddress,
            PluginId,
            &[u8],
        ) -> Result<T, NotaResult>,
    ) -> Result<Vec<T>, NotaResult> {
        let Some(id) = self.rack_instrument.id() else {
            return Ok(Vec::new());
        };
        let plugin_id = id.to_string();
        let mut output = Vec::new();
        for (track, host, chain) in instrument_rack_keys(routing, tracks, &plugin_id) {
            if document.manifest()["tracks"][track]["instrument"]["bypassed"].as_bool()
                == Some(true)
            {
                continue;
            }
            let state = crate::rack::read_document_rack(document, LinkOwner::Track(track), host)?;
            let drum = (host <= -100_000).then(|| (-100_000_i64 - i64::from(host)) as usize);
            let address = HostedInstrumentAddress {
                drum,
                chain: chain as usize,
            };
            let leaf = &state
                .chains
                .get(address.chain)
                .ok_or(NotaResult::InvalidArg)?
                .instrument;
            if leaf.bypassed {
                continue;
            }
            if leaf.plugin_id != plugin_id || leaf.kind != -1 || output.len() >= MAX_NODES {
                return Err(NotaResult::InvalidArg);
            }
            let data = leaf.payload.bytes().ok_or(NotaResult::InvalidArg)?;
            output.push(prepare(track, address, id, data)?);
        }
        Ok(output)
    }

    pub(crate) fn rack_plugin_full(&self, routing: &RoutingIdentities, tracks: &[i32]) -> bool {
        let instrument_count = self.rack_instrument.id().map_or(0, |id| {
            instrument_rack_keys(routing, tracks, &id.to_string()).count()
        });
        let effect_count = self
            .rack_effect
            .id()
            .map_or(0, |id| rack_keys(routing, tracks, &id.to_string()).count());
        self.nodes.len()
            + rack_keys(routing, tracks, STOCK_ID).count()
            + effect_count
            + instrument_count
            >= MAX_NODES
    }

    pub(super) fn rack_effect_ids(&self) -> impl Iterator<Item = PluginId> + use<> {
        self.worker
            .is_some()
            .then_some(PluginId::AppleLowPass)
            .into_iter()
            .chain(self.rack_effect.id())
    }

    #[cfg(any(
        test,
        target_os = "linux",
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    pub(super) fn refresh_rack_effect(&mut self) {
        self.rack_editors.discard_binary_effects();
        self.rack_control = None;
        self.invalidate();
    }

    fn rack_effect_allowed(&self, id: PluginId) -> bool {
        if id == PluginId::AppleLowPass {
            self.worker.as_ref().is_some_and(TrustedWorker::check)
        } else {
            self.rack_effect.worker_allowed(id)
        }
    }

    pub(super) fn validate_rack_editor(
        &self,
        target: super::rack_editor::Target,
        id: PluginId,
    ) -> bool {
        if target.slot.is_some() {
            self.rack_effect_allowed(id)
        } else {
            self.rack_instrument.worker_allowed(id)
        }
    }

    pub(crate) fn open_stock_rack(
        &self,
        rate: u32,
        bytes: &[u8],
    ) -> Result<PluginHost, NotaResult> {
        if bytes.len() > 32 * 1024 {
            return Err(NotaResult::InvalidArg);
        }
        let worker = self.worker.as_ref().ok_or(NotaResult::InvalidArg)?;
        let mut host = worker
            .open(rate, CONTROL_TIMEOUT)
            .map_err(|_| NotaResult::InvalidArg)?;
        if !bytes.is_empty() {
            let state = PluginState::from_bytes(PluginId::AppleLowPass, bytes.to_vec())
                .map_err(|_| NotaResult::InvalidArg)?;
            host.restore_state(&state)
                .map_err(|_| NotaResult::InvalidArg)?;
        }
        Ok(host)
    }

    pub(crate) fn open_rack_effect(
        &self,
        id: PluginId,
        rate: u32,
        bytes: &[u8],
        editor: bool,
    ) -> Result<PluginHost, NotaResult> {
        if id == PluginId::AppleLowPass {
            self.open_stock_rack(rate, bytes)
        } else {
            self.rack_effect.open(id, rate, bytes, editor)
        }
    }

    pub(crate) fn rack_effect_control(
        &mut self,
        id: u64,
        plugin_id: PluginId,
        bytes: &[u8],
        rate: u32,
    ) -> Result<&mut PluginHost, NotaResult> {
        if !self.rack_effect_allowed(plugin_id) {
            self.rack_control = None;
            return Err(NotaResult::InvalidArg);
        }
        if self.rack_control.as_ref().is_none_or(|control| {
            control.id != id || control.rate != rate || control.state != bytes
        }) {
            self.rack_control = Some(RackControl {
                id,
                rate,
                state: bytes.to_vec(),
                plugin: self.open_rack_effect(plugin_id, rate, bytes, false)?,
            });
        }
        Ok(&mut self
            .rack_control
            .as_mut()
            .expect("opened rack control")
            .plugin)
    }

    fn prepare_rack_effects<T>(
        &self,
        document: &ProjectDocument,
        tracks: &[i32],
        rack: impl Iterator<Item = (NodeId, i32, i32, i32)>,
        mut prepare: impl FnMut(
            NodeId,
            Option<usize>,
            HostedEffectAddress,
            PluginId,
            &[u8],
            bool,
        ) -> Result<T, NotaResult>,
    ) -> Result<Vec<T>, NotaResult> {
        let mut effects = Vec::new();
        for (node, host, chain, slot) in rack {
            let owner = match node {
                NodeId::Master => LinkOwner::Master,
                NodeId::Track(index) => LinkOwner::Track(index),
            };
            let parent = match node {
                NodeId::Master => &document.manifest()["master"],
                NodeId::Track(index) => &document.manifest()["tracks"][index],
            };
            let rack_slot = usize::try_from(host).ok();
            let outer = rack_slot.map_or(&parent["instrument"], |index| &parent["devices"][index]);
            if outer["bypassed"].as_bool() == Some(true) {
                continue;
            }
            let drum = (host <= -100_000).then(|| (-100_000_i64 - i64::from(host)) as usize);
            let address = HostedEffectAddress {
                drum,
                chain: chain as usize,
                slot: slot as usize,
            };
            let state = crate::rack::read_document_rack(document, owner, host)?;
            let child = state
                .chains
                .get(address.chain)
                .and_then(|chain| chain.effects.get(address.slot))
                .ok_or(NotaResult::InvalidArg)?;
            if child.bypassed {
                continue;
            }
            if ndms_racks::links::nested_sidechains(parent)
                .map_err(|_| NotaResult::InvalidArg)?
                .iter()
                .any(|route| {
                    route.host == host
                        && route.chain == address.chain
                        && route.slot == slot
                        && route.source.is_some()
                })
            {
                return Err(NotaResult::InvalidArg);
            }
            if child.kind != -1 || effects.len() >= MAX_NODES {
                return Err(NotaResult::InvalidArg);
            }
            let id = child
                .plugin_id
                .parse()
                .map_err(|_| NotaResult::InvalidArg)?;
            let bytes = child.payload.bytes().ok_or(NotaResult::InvalidArg)?;
            let track = match node {
                NodeId::Master => MASTER_TRACK_ID,
                NodeId::Track(index) => *tracks.get(index).ok_or(NotaResult::InvalidArg)?,
            };
            let editor_hold = self.rack_editors.effect_open(super::rack_editor::Target {
                track,
                host,
                chain,
                slot: Some(slot),
            });
            effects.push(prepare(node, rack_slot, address, id, bytes, editor_hold)?);
        }
        Ok(effects)
    }

    pub(super) fn invalidate(&mut self) {
        self.offline = None;
    }

    pub(crate) fn reconcile_rack_hosts(&mut self, routing: &RoutingIdentities, tracks: &[i32]) {
        // The next render may bypass the hosted path entirely after the last removal.
        self.invalidate();
        let still_present = |identity: u64, plugin: PluginId| {
            let name = plugin.to_string();
            std::iter::once(MASTER_TRACK_ID)
                .chain(tracks.iter().copied())
                .any(|track| {
                    routing
                        .rack_plugin_effects(track, &name)
                        .any(|(host, chain, slot)| {
                            routing.query(track, host, chain, 1, slot) == Some(identity)
                        })
                        || routing
                            .rack_plugin_instruments(track, &name)
                            .any(|(host, chain)| {
                                routing.query(track, host, chain, 0, -1) == Some(identity)
                            })
                })
        };
        if self
            .rack_control
            .as_ref()
            .is_some_and(|control| !still_present(control.id, control.plugin.info().descriptor.id))
        {
            self.rack_control = None;
        }
        self.rack_editors.retain_current(still_present);
    }

    #[cfg(test)]
    pub(super) fn rack_worker_cache(&self) -> (bool, bool) {
        (self.offline.is_some(), self.rack_control.is_some())
    }

    fn enqueue(&mut self, id: u64, name: String, sample_rate: u32) -> Result<(), NotaResult> {
        if self.nodes.len() >= MAX_NODES || self.nodes.contains_key(&id) {
            return Err(NotaResult::InvalidArg);
        }
        let worker = self
            .worker
            .clone()
            .filter(TrustedWorker::check)
            .ok_or(NotaResult::InvalidArg)?;
        let mut instance = Instance {
            state: State::Waiting,
            worker,
            sample_rate,
            name,
            editor_open: false,
            editor_keys: EditorLease::default(),
            pending_state: None,
        };
        if !self
            .nodes
            .values()
            .any(|node| matches!(node.state, State::Loading { .. }))
        {
            instance.start()?;
        }
        self.nodes.insert(id, instance);
        self.invalidate();
        Ok(())
    }

    fn service(&mut self, current: &HashSet<u64>) -> i32 {
        let before = self.nodes.len();
        self.nodes.retain(|key, _| current.contains(key));
        let mut changed = before - self.nodes.len();
        let mut claims = None;
        for node in self.nodes.values_mut() {
            if !node.worker.check() && !matches!(node.state, State::Failed { .. }) {
                node.editor_fault(PluginError::InvalidRequest(
                    "approved host executable changed",
                ));
                changed += 1;
                continue;
            }
            if node.editor_open {
                let claims = claims.get_or_insert_with(plugin_editor::claims);
                match node.service_editor(claims) {
                    Ok(editor_changed) => changed += usize::from(editor_changed),
                    Err(error) => {
                        node.editor_fault(error);
                        changed += 1;
                    }
                }
                continue;
            }
            let State::Loading { receiver, .. } = &node.state else {
                continue;
            };
            let result = match receiver.try_recv() {
                Ok(result) => result,
                Err(TryRecvError::Empty) => continue,
                Err(TryRecvError::Disconnected) => Err(PluginError::Protocol("load worker ended")),
            };
            node.state = match result {
                Ok(mut host) => {
                    let restored = node
                        .pending_state
                        .as_ref()
                        .map(|state| host.restore_state(state))
                        .transpose();
                    match restored {
                        Ok(_) => {
                            node.pending_state = None;
                            State::Ready(Box::new(host))
                        }
                        Err(error) => State::Failed {
                            reason: 6,
                            detail: error.to_string(),
                        },
                    }
                }
                Err(error) => State::Failed {
                    reason: 6,
                    detail: error.to_string(),
                },
            };
            changed += 1;
        }
        if !self
            .nodes
            .values()
            .any(|node| matches!(node.state, State::Loading { .. }))
            && let Some((_, node)) = self
                .nodes
                .iter_mut()
                .filter(|(_, node)| matches!(node.state, State::Waiting))
                .min_by_key(|(id, _)| **id)
        {
            if node.start().is_err() {
                node.state = State::Failed {
                    reason: 6,
                    detail: "could not start the isolated host".into(),
                };
            }
            changed += 1;
        }
        if changed != 0 {
            self.invalidate();
        }
        changed as i32
    }

    fn count_pending(&self) -> i32 {
        self.nodes
            .values()
            .filter(|node| matches!(node.state, State::Waiting | State::Loading { .. }))
            .count() as i32
    }

    fn state(&self, id: u64) -> Option<(i32, i32, &str)> {
        Some(self.nodes.get(&id)?.state())
    }

    pub(super) fn node(&mut self, id: u64) -> Option<&mut PluginHost> {
        let node = self.nodes.get_mut(&id)?;
        if !node.worker.check() {
            return None;
        }
        match &mut node.state {
            State::Ready(host) => Some(host),
            _ => None,
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "offline render boundary carries the current project, clock and routing snapshot"
    )]
    pub(crate) fn render(
        &mut self,
        document: &ProjectDocument,
        rate: u32,
        frame: u64,
        revision: u64,
        custom: &CustomPrograms,
        routing: &RoutingIdentities,
        tracks: &[i32],
        out: &mut [[f32; 2]],
    ) -> Result<Option<u64>, NotaResult> {
        let current = keys(document, routing, tracks).collect::<Vec<_>>();
        let managed = current
            .iter()
            .filter(|(id, _, _)| self.nodes.contains_key(id))
            .copied()
            .collect::<Vec<_>>();
        let effect_ids = self
            .rack_effect_ids()
            .map(|id| id.to_string())
            .collect::<Vec<_>>();
        let mut effect_keys = effect_ids
            .iter()
            .flat_map(|id| rack_keys(routing, tracks, id))
            .peekable();
        let has_rack = effect_keys.peek().is_some();
        let has_instruments = self.rack_instrument.id().is_some_and(|id| {
            instrument_rack_keys(routing, tracks, &id.to_string())
                .next()
                .is_some()
        });
        if managed.is_empty() && !has_rack && !has_instruments {
            self.invalidate();
            return Ok(None);
        }
        if managed
            .iter()
            .any(|(id, _, _)| !self.nodes[id].worker.check())
        {
            self.invalidate();
            return Err(NotaResult::InvalidArg);
        }
        if self
            .offline
            .as_ref()
            .is_none_or(|cache| cache.revision != revision || cache.rate != rate)
        {
            let mut manifest = document.manifest().clone();
            let mut inserts = Vec::new();
            for (id, node, index) in managed {
                if slot(&manifest, node, index)["bypassed"].as_bool() == Some(true) {
                    continue;
                }
                let instance = self.nodes.get_mut(&id).expect("managed instance");
                let State::Ready(control) = &mut instance.state else {
                    bypass(&mut manifest, node, index);
                    continue;
                };
                let state = control.save_state().map_err(|_| NotaResult::Unknown)?;
                let mut host = instance
                    .worker
                    .open(rate, CONTROL_TIMEOUT)
                    .map_err(|_| NotaResult::Unknown)?;
                host.restore_state(&state)
                    .map_err(|_| NotaResult::Unknown)?;
                host.set_automatic_sleep(!self.sleep.get(&id).copied().unwrap_or(false))
                    .and_then(|()| host.set_editor_hold(instance.editor_open))
                    .map_err(|_| NotaResult::Unknown)?;
                inserts.push(
                    PreparedOfflineHostedInsert::new(node, index, host)
                        .map_err(|_| NotaResult::InvalidArg)?,
                );
            }
            let document = document
                .with_manifest(manifest)
                .map_err(|_| NotaResult::InvalidArg)?;
            let rack_effects = self.prepare_rack_effects(
                &document,
                tracks,
                effect_keys,
                |node, rack_slot, address, id, bytes, editor_hold| {
                    let mut plugin = self.open_rack_effect(id, rate, bytes, false)?;
                    plugin
                        .set_automatic_sleep(true)
                        .map_err(|_| NotaResult::Unknown)?;
                    if editor_hold {
                        plugin
                            .set_editor_hold(true)
                            .map_err(|_| NotaResult::Unknown)?;
                    }
                    PreparedOfflineRackEffect::new(node, rack_slot, address, plugin)
                        .map_err(|_| NotaResult::InvalidArg)
                },
            )?;
            let rack_instruments = self.prepare_rack_instruments(
                &document,
                routing,
                tracks,
                |track, address, id, bytes| {
                    let plugin = self.open_rack_instrument(id, rate, bytes)?;
                    PreparedOfflineRackInstrument::new(track, address, plugin)
                        .map_err(|_| NotaResult::InvalidArg)
                },
            )?;
            let renderer = HostedOfflineRenderer::prepare_with_rack_plugins(
                &document,
                rate,
                inserts,
                rack_effects,
                rack_instruments,
                custom,
                StreamingPolicy::Memory,
            )
            .map_err(|_| NotaResult::InvalidArg)?;
            self.offline = Some(Offline {
                renderer,
                revision,
                rate,
            });
        }
        let render = &mut self
            .offline
            .as_mut()
            .expect("prepared offline host")
            .renderer;
        if render.position() != frame {
            render.seek(frame).map_err(|_| NotaResult::Unknown)?;
        }
        render.process(out).map_err(|_| NotaResult::Unknown)?;
        Ok(Some(render.position()))
    }
}

fn device_id(engine: &Engine, track: i32, slot: i32) -> Option<u64> {
    let device = if track == MASTER_TRACK_ID {
        &engine.document().manifest()["master"]["devices"][usize::try_from(slot).ok()?]
    } else {
        &engine.document().manifest()["tracks"][engine.track_index(track)?]["devices"]
            [usize::try_from(slot).ok()?]
    };
    if !is_stock(device) {
        return None;
    }
    engine.routing_identities.query(track, -1, -1, 1, slot)
}

pub(super) fn stock_is_live(engine: &Engine, track: i32, index: i32) -> bool {
    if !engine.runtime.has_output()
        || !device_id(engine, track, index).is_some_and(|id| engine.hosted.nodes.contains_key(&id))
    {
        return false;
    }
    let node = if track == MASTER_TRACK_ID {
        NodeId::Master
    } else if let Some(index) = engine.track_index(track) {
        NodeId::Track(index)
    } else {
        return false;
    };
    slot(engine.document().manifest(), node, index as usize)["bypassed"] != true
}

pub(super) fn attached(engine: &mut Engine, track: i32, slot: i32) -> Option<&mut PluginHost> {
    let id = device_id(engine, track, slot)?;
    engine.hosted.node(id)
}

pub(super) fn save_state(
    engine: &mut Engine,
    track: i32,
    slot: i32,
) -> Option<Option<PluginState>> {
    let id = device_id(engine, track, slot)?;
    let row = engine.hosted.nodes.get_mut(&id)?;
    if !row.worker.check() {
        return Some(None);
    }
    Some(match &mut row.state {
        State::Ready(host) => host.save_state().ok(),
        _ => row.pending_state.clone(),
    })
}

pub(super) fn restore_state(
    engine: &mut Engine,
    track: i32,
    slot: i32,
    bytes: &[u8],
) -> Option<Result<(), NotaResult>> {
    let id = device_id(engine, track, slot)?;
    if stock_is_live(engine, track, slot) {
        return Some(Err(NotaResult::AudioDevice));
    }
    let row = engine.hosted.nodes.get_mut(&id)?;
    if !row.worker.check() {
        return Some(Err(NotaResult::InvalidArg));
    }
    let result = (|| {
        if bytes.len() > 32 * 1024 {
            return Err(NotaResult::InvalidArg);
        }
        let state = PluginState::from_bytes(PluginId::AppleLowPass, bytes.to_vec())
            .map_err(|_| NotaResult::InvalidArg)?;
        if let State::Ready(host) = &mut row.state {
            host.restore_state(&state)
                .map_err(|_| NotaResult::Unknown)?;
        } else {
            row.pending_state = Some(state);
        }
        Ok(())
    })();
    if result.is_ok() {
        engine.hosted.invalidate();
    }
    Some(result)
}

pub(super) fn status_runtime(engine: &Engine, track: i32, slot: i32) -> Option<(i32, i32, &str)> {
    engine.hosted.state(device_id(engine, track, slot)?)
}

pub(super) fn approved_stock_insert(
    engine: &mut Engine,
    track: i32,
    entry: &super::catalog::Entry,
) -> Option<i32> {
    if entry.instrument
        || entry.identifier != STOCK_ID
        || engine.runtime.running()
        || engine.hosted.nodes.len() >= MAX_NODES
        || !engine
            .hosted
            .worker
            .as_ref()
            .is_some_and(TrustedWorker::check)
    {
        return None;
    }
    let track_index = engine.track_index(track);
    let index = engine
        .edit_manifest(|manifest| {
            let bus = if track == MASTER_TRACK_ID {
                &mut manifest["master"]
            } else {
                &mut manifest["tracks"][track_index.ok_or(NotaResult::InvalidArg)?]
            };
            if bus["devices"].is_null() {
                bus["devices"] = json!([]);
            }
            let devices = bus["devices"]
                .as_array_mut()
                .ok_or(NotaResult::InvalidArg)?;
            let index = i32::try_from(devices.len()).map_err(|_| NotaResult::InvalidArg)?;
            devices.push(json!({"builtinKind":-1,"pluginId":STOCK_ID}));
            Ok(index)
        })
        .ok()?;
    let id = device_id(engine, track, index)?;
    let rate = engine.sample_rate();
    // An inserted row remains addressable as a visible failed load if spawning fails.
    if engine.hosted.enqueue(id, entry.name.clone(), rate).is_err() {
        let worker = engine.hosted.worker.clone()?;
        engine.hosted.nodes.insert(
            id,
            Instance {
                state: State::Failed {
                    reason: 6,
                    detail: "could not start the isolated host".into(),
                },
                worker,
                sample_rate: rate,
                name: entry.name.clone(),
                editor_open: false,
                editor_keys: EditorLease::default(),
                pending_state: None,
            },
        );
    }
    Some(index)
}

/// Explicit host configuration for this engine and current project. No manifest path is used.
///
/// # Safety
/// The host path is a readable, NUL-terminated UTF-8 C string.
#[cfg(target_os = "macos")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ndms_pluginhost_allow_stock_au(
    handle: *mut NotaEngine,
    worker: *const c_char,
) -> NotaResult {
    change(handle, |engine| {
        if worker.is_null()
            || engine.runtime.running()
            || engine.hosted.has_nodes()
            || engine.hosted_nodes_active()
        {
            return Err(NotaResult::InvalidArg);
        }
        let worker = unsafe { CStr::from_ptr(worker) }
            .to_str()
            .map_err(|_| NotaResult::InvalidArg)?;
        let worker = TrustedWorker::new(Path::new(worker))?;
        let approval = Arc::new(());
        let mut diagnostic = DIAGNOSTIC_WORKER.lock().map_err(|_| NotaResult::Unknown)?;
        *diagnostic = Some((Arc::downgrade(&approval), worker.clone()));
        engine.hosted.diagnostic_approval = Some(approval);
        engine.hosted.worker = Some(worker);
        Ok(())
    })
}

fn service(engine: &mut Engine) -> i32 {
    engine.stop_failed_hosted_output();
    let tracks = (0..engine.track_count() as usize)
        .filter_map(|index| engine.track_id(index))
        .collect::<Vec<_>>();
    let current = keys(engine.document(), &engine.routing_identities, &tracks)
        .map(|(id, _, _)| id)
        .collect::<HashSet<_>>();
    let top = engine.hosted.service(&current);
    top.saturating_add(super::rack_editor::service(engine))
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_plugin_loads_service(handle: *mut NotaEngine) -> i32 {
    access(handle, 0, 0, service)
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_plugin_loads_wait(handle: *mut NotaEngine, timeout_ms: i32) -> i32 {
    access(handle, 0, 0, |engine| {
        let until = Instant::now() + Duration::from_millis(timeout_ms.clamp(0, 30_000) as u64);
        loop {
            service(engine);
            let pending = engine.hosted.count_pending();
            let remaining = until.saturating_duration_since(Instant::now());
            if pending == 0 || remaining.is_zero() {
                return pending;
            }
            thread::sleep(remaining.min(Duration::from_millis(2)));
        }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_device_plugin_load_action(
    handle: *mut NotaEngine,
    track: i32,
    slot: i32,
    action: i32,
) -> NotaResult {
    change(handle, |engine| {
        let id = device_id(engine, track, slot).ok_or(NotaResult::InvalidArg)?;
        let node = engine
            .hosted
            .nodes
            .get_mut(&id)
            .ok_or(NotaResult::InvalidArg)?;
        match (action, &mut node.state) {
            (1, State::Loading { deadline, .. }) if Instant::now() >= *deadline => {
                *deadline = Instant::now() + TIMEOUT;
            }
            (2, State::Waiting | State::Loading { .. }) => {
                node.state = State::Failed {
                    reason: 3,
                    detail: String::new(),
                };
            }
            (3, State::Failed { .. }) if node.worker.check() => node.start()?,
            _ => return Err(NotaResult::InvalidArg),
        }
        engine.hosted.invalidate();
        Ok(())
    })
}

fn routing_id(engine: &Engine, track: i32, slot: i32) -> Option<u64> {
    match slot {
        -1 => engine.routing_identities.query(track, -1, -1, 0, -1),
        0.. => engine.routing_identities.query(track, -1, -1, 1, slot),
        _ => None,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_plugin_set_sleep_mode(
    handle: *mut NotaEngine,
    track: i32,
    slot: i32,
    mode: i32,
) -> NotaResult {
    change(handle, |engine| {
        if !(0..=1).contains(&mode) {
            return Err(NotaResult::InvalidArg);
        }
        let id = routing_id(engine, track, slot).ok_or(NotaResult::InvalidArg)?;
        if stock_is_live(engine, track, slot) {
            return Err(NotaResult::AudioDevice);
        }
        if let Some(host) = attached(engine, track, slot) {
            host.set_automatic_sleep(mode == 0)
                .map_err(|_| NotaResult::Unknown)?;
        }
        if mode == 0 {
            engine.hosted.sleep.remove(&id);
        } else {
            engine.hosted.sleep.insert(id, true);
        }
        engine.runtime.sleep_inhibited.store(
            !engine.hosted.sleep.is_empty(),
            std::sync::atomic::Ordering::Relaxed,
        );
        engine.hosted.invalidate();
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_plugin_sleep_mode(handle: *const NotaEngine, track: i32, slot: i32) -> i32 {
    access(handle, 0, 0, |engine| {
        routing_id(engine, track, slot)
            .and_then(|id| engine.hosted.sleep.get(&id))
            .map_or(0, |&never| i32::from(never))
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_plugin_last_touched_param(
    handle: *mut NotaEngine,
    track: i32,
    slot: i32,
) -> i32 {
    access(handle, -1, -1, |engine| {
        let mut result = || {
            let host = attached(engine, track, slot)?;
            let touched = host.take_last_touched().ok()??;
            host.info()
                .parameters
                .iter()
                .position(|parameter| parameter.id == touched)
                .and_then(|index| i32::try_from(index).ok())
        };
        let index = result().unwrap_or(-1);
        if index >= 0 {
            engine.hosted.invalidate();
        }
        index
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_plugin_open_editor(
    handle: *mut NotaEngine,
    track: i32,
    slot: i32,
) -> NotaResult {
    change(handle, |engine| {
        let id = device_id(engine, track, slot).ok_or(NotaResult::InvalidArg)?;
        if stock_is_live(engine, track, slot) {
            return Err(NotaResult::AudioDevice);
        }
        let host = engine.hosted.node(id).ok_or(NotaResult::InvalidArg)?;
        host.service_editor(&plugin_editor::claims())
            .and_then(|_| host.open_editor())
            .map_err(|_| NotaResult::Unknown)?;
        engine
            .hosted
            .nodes
            .get_mut(&id)
            .expect("managed editor")
            .editor_open = true;
        engine.hosted.invalidate();
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_plugin_close_editor(
    handle: *mut NotaEngine,
    track: i32,
    slot: i32,
) -> NotaResult {
    change(handle, |engine| {
        let id = device_id(engine, track, slot).ok_or(NotaResult::InvalidArg)?;
        let host = engine.hosted.node(id).ok_or(NotaResult::InvalidArg)?;
        host.close_editor().map_err(|_| NotaResult::Unknown)?;
        let node = engine.hosted.nodes.get_mut(&id).expect("managed editor");
        if let Err(error) = node.service_editor(&plugin_editor::claims()) {
            node.editor_fault(error);
        }
        engine.hosted.invalidate();
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_plugin_editor_is_open(
    handle: *const NotaEngine,
    track: i32,
    slot: i32,
) -> i32 {
    access(handle, 0, 0, |engine| {
        let Some(id) = device_id(engine, track, slot) else {
            return 0;
        };
        let Some(node) = engine.hosted.nodes.get_mut(&id) else {
            return 0;
        };
        if !node.editor_open {
            return 0;
        }
        let changed = match node.service_editor(&plugin_editor::claims()) {
            Ok(changed) => changed,
            Err(error) => {
                node.editor_fault(error);
                true
            }
        };
        let visible = node.editor_open;
        if changed {
            engine.hosted.invalidate();
        }
        i32::from(visible)
    })
}
