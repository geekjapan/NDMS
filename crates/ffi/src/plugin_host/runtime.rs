// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::{HashMap, HashSet};
#[cfg(target_os = "macos")]
use std::ffi::{CStr, c_char};
use std::path::Path;
#[cfg(unix)]
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
#[cfg(target_os = "macos")]
use std::sync::{Mutex, Weak};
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
use ndms_plugins::{OpenCancellation, PluginError, PluginHost, PluginId, PluginState};
use ndms_project::ProjectDocument;
use ndms_racks::{HostedEffectAddress, HostedInstrumentAddress, links::LinkOwner};
use serde_json::{Value, json};

use crate::freeze::FreezeState;
use crate::plugin_editor::{self, EditorLease};
use crate::state::{Engine, MASTER_TRACK_ID};
use crate::tracks::identity::RoutingIdentities;
use crate::{NotaEngine, NotaResult, access, change};

use super::device;
use super::rack_instrument::{Approved, Permission};

mod live;
mod track_effect;
pub(super) use live::{LiveStart, parse_live_state};
pub(super) use track_effect::insert as approved_binary_insert;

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
                    "approved plugin or host executable changed",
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
        rate: f64,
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

    fn open(&self, rate: f64, timeout: Duration) -> Result<PluginHost, PluginError> {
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
    worker.open(48_000.0, CONTROL_TIMEOUT).ok()
}

type OpenResult = Result<PluginHost, PluginError>;

#[derive(Clone)]
enum Source {
    Stock(TrustedWorker),
    Binary(Arc<Approved>),
}

impl Source {
    fn id(&self) -> PluginId {
        match self {
            Self::Stock(_) => PluginId::AppleLowPass,
            Self::Binary(grant) => grant.id,
        }
    }

    fn worker(&self) -> &TrustedWorker {
        match self {
            Self::Stock(worker) => worker,
            Self::Binary(grant) => &grant.worker,
        }
    }

    fn matches(&self, row: &Value) -> bool {
        match self {
            Self::Stock(_) => is_stock(row),
            Self::Binary(grant) => track_effect::matches(row, grant),
        }
    }

    fn check(&self) -> bool {
        self.worker().check()
    }

    fn check_effect(host: PluginHost) -> OpenResult {
        if host.info().instrument {
            return Err(PluginError::InvalidRequest(
                "approved plugin is not an effect",
            ));
        }
        Ok(host)
    }

    fn load(&self, rate: f64, cancellation: &OpenCancellation) -> OpenResult {
        let approval = match self {
            Self::Stock(_) => None,
            Self::Binary(grant) => Some(&grant.binary),
        };
        let host = PluginHost::open_cancellable(
            self.worker().verified_path()?,
            self.id(),
            approval,
            rate,
            TIMEOUT,
            cancellation,
        )?;
        Self::check_effect(host)
    }

    fn open(&self, rate: f64, timeout: Duration, editor: bool) -> OpenResult {
        match self {
            Self::Stock(worker) => worker.open(rate, timeout),
            Self::Binary(grant) => {
                let host =
                    grant
                        .worker
                        .open_binary(grant.id, &grant.binary, rate, timeout, editor)?;
                Self::check_effect(host)
            }
        }
    }
}

struct Loading {
    cancel: Arc<OpenCancellation>,
    thread: Option<thread::JoinHandle<OpenResult>>,
}

impl Loading {
    fn poll(&mut self) -> Option<OpenResult> {
        if !self.thread.as_ref()?.is_finished() {
            return None;
        }
        Some(
            self.thread
                .take()?
                .join()
                .unwrap_or(Err(PluginError::Protocol("load worker ended"))),
        )
    }
}

impl Drop for Loading {
    fn drop(&mut self) {
        if let Some(thread) = self.thread.take() {
            self.cancel.cancel();
            let _ = thread.join();
        }
    }
}

enum State {
    Waiting,
    Loading { load: Loading, deadline: Instant },
    Ready(Box<PluginHost>),
    Failed { reason: i32, detail: String },
}

struct Instance {
    state: State,
    source: Source,
    sample_rate: f64,
    name: String,
    editor_open: bool,
    editor_keys: EditorLease,
    pending_state: Option<PluginState>,
    editor_state: Option<PluginState>,
}

impl Instance {
    fn start(&mut self) -> Result<(), NotaResult> {
        let permit = StartPermit::reserve()?;
        let cancel = Arc::new(OpenCancellation::default());
        let cancellation = cancel.clone();
        let source = self.source.clone();
        let rate = self.sample_rate;
        let thread = thread::Builder::new()
            .name("ndms-abi-plugin-load".into())
            .spawn(move || {
                let _permit = permit;
                source.load(rate, &cancellation)
            })
            .map_err(|_| NotaResult::Unknown)?;
        self.state = State::Loading {
            load: Loading {
                cancel,
                thread: Some(thread),
            },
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
        let changed = self.editor_open != window.is_some();
        self.editor_open = window.is_some();
        if window.is_none() {
            self.editor_keys.release();
            if changed && matches!(self.source, Source::Binary(_)) {
                let saved = self.editor_state.insert(host.save_state()?);
                let mut control = self.source.open(self.sample_rate, CONTROL_TIMEOUT, false)?;
                control.restore_state(saved)?;
                **host = control;
            }
        }
        Ok(changed)
    }

    fn editor_needs_save(&self) -> bool {
        self.editor_state.is_some()
            || (self.editor_open && matches!(self.source, Source::Binary(_)))
    }

    fn editor_fault(&mut self, error: PluginError) {
        // A failed editor-to-control handoff can leave the next host without the latest edit.
        if let Some(saved) = &self.editor_state {
            self.pending_state = Some(saved.clone());
        }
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
    rate: f64,
    offline_mode: bool,
}

#[derive(Default)]
pub(crate) struct Runtime {
    worker: Option<TrustedWorker>,
    #[cfg(target_os = "macos")]
    diagnostic_approval: Option<Arc<()>>,
    nodes: HashMap<u64, Instance>,
    sleep: HashMap<u64, Arc<AtomicBool>>,
    offline: Option<Offline>,
    rack_control: Option<RackControl>,
    pub(super) rack_editors: super::rack_editor::Editors,
    pub(super) rack_instrument: super::rack_instrument::Permission<true>,
    pub(super) rack_effect: Permission<false>,
    track_effect: Permission<false>,
}

struct RackControl {
    id: u64,
    rate: f64,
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

fn needs_host(node: NodeId, tracks: &[i32], freeze: &FreezeState) -> bool {
    !matches!(node, NodeId::Track(i) if freeze.contains(tracks[i]))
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
                .filter(|(_, device)| is_stock(device) || track_effect::id(device).is_some())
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

    /// Unavailable direct effects remain in the saved project, never in the audio graph.
    pub(crate) fn bypass_unavailable(
        &self,
        document: &ProjectDocument,
        routing: &RoutingIdentities,
        tracks: &[i32],
    ) -> Result<Option<ProjectDocument>, NotaResult> {
        let mut projected = None;
        for (id, node, index) in keys(document, routing, tracks) {
            let row = slot(document.manifest(), node, index);
            if row["bypassed"] == true {
                continue;
            }
            let instance = self
                .nodes
                .get(&id)
                .filter(|entry| entry.source.matches(row));
            if instance.map_or_else(
                || track_effect::requires_attachment(row),
                |entry| !matches!(entry.state, State::Ready(_)),
            ) {
                bypass(
                    projected.get_or_insert_with(|| document.manifest().clone()),
                    node,
                    index,
                );
            }
        }
        projected
            .map(|manifest| {
                document
                    .with_manifest(manifest)
                    .map_err(|_| NotaResult::InvalidArg)
            })
            .transpose()
    }

    pub(crate) fn has_current_nodes(
        &self,
        document: &ProjectDocument,
        routing: &RoutingIdentities,
        tracks: &[i32],
        freeze: Option<&FreezeState>,
    ) -> bool {
        let playing = |node| freeze.is_none_or(|state| needs_host(node, tracks, state));
        keys(document, routing, tracks).any(|(id, node, index)| {
            playing(node)
                && self.nodes.get(&id).is_some_and(|instance| {
                    instance
                        .source
                        .matches(slot(document.manifest(), node, index))
                })
        }) || self
            .rack_effect_ids()
            .any(|id| rack_keys(routing, tracks, &id.to_string()).any(|(node, ..)| playing(node)))
            || self.rack_instrument.id().is_some_and(|id| {
                instrument_rack_keys(routing, tracks, &id.to_string())
                    .any(|(i, ..)| playing(NodeId::Track(i)))
            })
    }

    pub(crate) fn open_rack_instrument(
        &self,
        id: PluginId,
        rate: f64,
        state: &[u8],
    ) -> Result<PluginHost, NotaResult> {
        self.rack_instrument.open(id, rate, state, false)
    }

    pub(crate) fn rack_instrument_control(
        &mut self,
        id: u64,
        plugin: PluginId,
        bytes: &[u8],
        rate: f64,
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
        freeze: &FreezeState,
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
            if freeze.contains(tracks[track])
                || document.manifest()["tracks"][track]["instrument"]["bypassed"].as_bool()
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
        rate: f64,
        bytes: &[u8],
    ) -> Result<PluginHost, NotaResult> {
        if bytes.len() > PluginState::MAX_BYTES {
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
        rate: f64,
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
        rate: f64,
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

    pub(crate) fn invalidate(&mut self) {
        self.offline = None;
    }

    pub(crate) fn sleep_inhibited(&self) -> bool {
        self.sleep.values().any(|flag| flag.load(Ordering::Relaxed))
    }

    pub(crate) fn bind_instrument_sleep(
        &mut self,
        renderer: &mut ndms_engine::Renderer,
        routing: &RoutingIdentities,
        tracks: impl Iterator<Item = i32>,
    ) {
        for (index, track) in tracks.enumerate() {
            if let Some(id) = routing.query(track, -1, -1, 0, -1) {
                let flag = self.sleep.entry(id).or_default();
                renderer.bind_instrument_sleep_inhibition(index, Arc::clone(flag));
            }
        }
    }

    pub(crate) fn retain_direct(
        &mut self,
        document: &ProjectDocument,
        routing: &RoutingIdentities,
        tracks: &[i32],
    ) {
        if !self.sleep.is_empty() {
            let active: HashSet<_> = routing.direct_device_ids().collect();
            self.sleep.retain(|id, _| active.contains(id));
        }
        self.nodes.retain(|id, instance| {
            if matches!(instance.source, Source::Stock(_)) {
                return true;
            }
            let present = keys(document, routing, tracks).any(|(key, node, index)| {
                key == *id
                    && instance
                        .source
                        .matches(slot(document.manifest(), node, index))
            });
            if !present {
                self.sleep.remove(id);
            }
            present
        });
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

    fn enqueue(
        &mut self,
        id: u64,
        source: Source,
        name: String,
        sample_rate: f64,
        pending_state: Option<PluginState>,
    ) -> Result<(), NotaResult> {
        if self.nodes.len() >= MAX_NODES || self.nodes.contains_key(&id) || !source.check() {
            return Err(NotaResult::InvalidArg);
        }
        let mut instance = Instance {
            state: State::Waiting,
            source,
            sample_rate,
            name,
            editor_open: false,
            editor_keys: EditorLease::default(),
            pending_state,
            editor_state: None,
        };
        if !self
            .nodes
            .values()
            .any(|node| matches!(node.state, State::Loading { .. }))
            && let Err(error) = instance.start()
        {
            instance.state = State::Failed {
                reason: 6,
                detail: "could not start the isolated host".into(),
            };
            self.nodes.insert(id, instance);
            self.invalidate();
            return Err(error);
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
            if !node.source.check() && !matches!(node.state, State::Failed { .. }) {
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
            let State::Loading { load, .. } = &mut node.state else {
                continue;
            };
            let Some(result) = load.poll() else {
                continue;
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
        if !node.source.check() {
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
    pub(crate) fn offline_renderer(
        &mut self,
        document: &ProjectDocument,
        rate: f64,
        revision: u64,
        offline_mode: bool,
        custom: &CustomPrograms,
        routing: &RoutingIdentities,
        tracks: &[i32],
        freeze: &FreezeState,
    ) -> Result<Option<&mut HostedOfflineRenderer>, NotaResult> {
        let playing = |node| needs_host(node, tracks, freeze);
        let managed = keys(document, routing, tracks)
            .filter(|(id, node, index)| {
                playing(*node)
                    && self.nodes.get(id).is_some_and(|instance| {
                        instance
                            .source
                            .matches(slot(document.manifest(), *node, *index))
                    })
            })
            .collect::<Vec<_>>();
        let effect_ids = self
            .rack_effect_ids()
            .map(|id| id.to_string())
            .collect::<Vec<_>>();
        let mut effect_keys = effect_ids
            .iter()
            .flat_map(|id| rack_keys(routing, tracks, id))
            .filter(|(node, ..)| playing(*node))
            .peekable();
        let has_rack = effect_keys.peek().is_some();
        let has_instruments = self.rack_instrument.id().is_some_and(|id| {
            instrument_rack_keys(routing, tracks, &id.to_string())
                .any(|(index, ..)| !freeze.contains(tracks[index]))
        });
        if managed.is_empty() && !has_rack && !has_instruments {
            self.invalidate();
            return Ok(None);
        }
        if managed.iter().any(|(id, node, index)| {
            slot(document.manifest(), *node, *index)["bypassed"] != true
                && matches!(self.nodes[id].state, State::Ready(_))
                && !self.nodes[id].source.check()
        }) {
            self.invalidate();
            return Err(NotaResult::InvalidArg);
        }
        if self.offline.as_ref().is_none_or(|cache| {
            cache.revision != revision || cache.rate != rate || cache.offline_mode != offline_mode
        }) {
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
                    .source
                    .open(rate, CONTROL_TIMEOUT, false)
                    .map_err(|_| NotaResult::Unknown)?;
                host.restore_state(&state)
                    .map_err(|_| NotaResult::Unknown)?;
                if !matches!(instance.source.id(), PluginId::Vst2(_)) {
                    host.set_automatic_sleep(
                        !self
                            .sleep
                            .get(&id)
                            .is_some_and(|flag| flag.load(Ordering::Relaxed)),
                    )
                    .and_then(|()| host.set_editor_hold(instance.editor_open))
                    .map_err(|_| NotaResult::Unknown)?;
                }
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
                freeze,
                |track, address, id, bytes| {
                    let plugin = self.open_rack_instrument(id, rate, bytes)?;
                    PreparedOfflineRackInstrument::new(track, address, plugin)
                        .map_err(|_| NotaResult::InvalidArg)
                },
            )?;
            let frozen = freeze.for_mix(&document, rate, tracks)?;
            let renderer = HostedOfflineRenderer::prepare_with_frozen_in_mode(
                &document,
                rate,
                inserts,
                (rack_effects, rack_instruments),
                custom,
                StreamingPolicy::Memory,
                frozen,
                offline_mode,
            )
            .map_err(|_| NotaResult::InvalidArg)?;
            self.offline = Some(Offline {
                renderer,
                revision,
                rate,
                offline_mode,
            });
        }
        Ok(self.offline.as_mut().map(|cache| &mut cache.renderer))
    }
}

fn device_row(engine: &Engine, track: i32, slot: i32) -> Option<&Value> {
    let slot = usize::try_from(slot).ok()?;
    let manifest = engine.document().manifest();
    let owner = if track == MASTER_TRACK_ID {
        &manifest["master"]
    } else {
        &manifest["tracks"][engine.track_index(track)?]
    };
    owner["devices"].get(slot)
}

fn device_id(engine: &Engine, track: i32, slot: i32) -> Option<u64> {
    let device = device_row(engine, track, slot)?;
    let id = engine.routing_identities.query(track, -1, -1, 1, slot)?;
    if let Some(instance) = engine.hosted.nodes.get(&id) {
        return instance.source.matches(device).then_some(id);
    }
    (is_stock(device) || track_effect::id(device).is_some()).then_some(id)
}

pub(super) fn direct_is_live(engine: &Engine, track: i32, index: i32) -> bool {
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

pub(crate) fn copy_effect_state(
    engine: &mut Engine,
    track: i32,
    slot: i32,
) -> Result<Option<Vec<u8>>, NotaResult> {
    let Some(id) = device_id(engine, track, slot) else {
        return Ok(None);
    };
    let Some(row) = engine.hosted.nodes.get_mut(&id) else {
        return Ok(None);
    };
    if !matches!(row.source, Source::Binary(_)) {
        return Ok(None);
    }
    if let State::Ready(host) = &mut row.state {
        if !row.source.check() {
            return Err(NotaResult::InvalidArg);
        }
        let state = host.save_state().map_err(|_| NotaResult::Unknown)?;
        return Ok(Some(state.as_bytes().to_vec()));
    }
    Ok(row
        .editor_state
        .as_ref()
        .or(row.pending_state.as_ref())
        .map(|state| state.as_bytes().to_vec()))
}

pub(super) fn save_state(
    engine: &mut Engine,
    track: i32,
    slot: i32,
) -> Option<Option<PluginState>> {
    let id = device_id(engine, track, slot)?;
    let row = engine.hosted.nodes.get_mut(&id)?;
    if !row.source.check() {
        return Some(None);
    }
    let binary = matches!(row.source, Source::Binary(_));
    let State::Ready(host) = &mut row.state else {
        let state = row
            .editor_state
            .clone()
            .or_else(|| row.pending_state.clone());
        return if binary && state.is_none() {
            None
        } else {
            Some(state)
        };
    };
    let state = match host.save_state() {
        Ok(state) => state,
        Err(error) if binary => {
            let prior = row.editor_state.clone();
            fault_after_state_error(engine, track, slot, id, prior.clone(), error);
            return prior.map(Some);
        }
        Err(_) => return Some(None),
    };
    if binary && !direct_is_live(engine, track, slot) {
        device::persist_effect_state(engine, track, slot, state.as_bytes()).ok()?;
        if let Some(row) = engine.hosted.nodes.get_mut(&id) {
            row.editor_state = None;
        }
    }
    Some(Some(state))
}

pub(super) fn restore_state(
    engine: &mut Engine,
    track: i32,
    slot: i32,
    bytes: &[u8],
) -> Option<Result<(), NotaResult>> {
    let Some(id) = device_id(engine, track, slot).filter(|id| engine.hosted.nodes.contains_key(id))
    else {
        return track_effect::requires_attachment(device_row(engine, track, slot)?)
            .then_some(Err(NotaResult::InvalidArg));
    };
    if direct_is_live(engine, track, slot) {
        return Some(Err(NotaResult::AudioDevice));
    }
    Some((|| {
        let row = &engine.hosted.nodes[&id];
        if !row.source.check() || bytes.len() > PluginState::MAX_BYTES {
            return Err(NotaResult::InvalidArg);
        }
        let state = PluginState::from_bytes(row.source.id(), bytes.to_vec())
            .map_err(|_| NotaResult::InvalidArg)?;
        if matches!(row.state, State::Ready(_)) {
            return edit_ready_state(engine, track, slot, id, Some(&state), |host| {
                host.restore_state(&state)
            });
        }
        if matches!(row.source, Source::Binary(_)) {
            let _permit = StartPermit::reserve()?;
            row.source
                .open(row.sample_rate, CONTROL_TIMEOUT, false)
                .map_err(|_| NotaResult::Unknown)?
                .restore_state(&state)
                .map_err(|_| NotaResult::Unknown)?;
            device::persist_effect_state(engine, track, slot, bytes)?;
        }
        let row = engine.hosted.nodes.get_mut(&id).expect("managed plugin");
        row.pending_state = Some(state);
        row.editor_state = None;
        engine.hosted.invalidate();
        Ok(())
    })())
}

pub(super) fn set_parameter(
    engine: &mut Engine,
    track: i32,
    slot: i32,
    index: usize,
    value: f32,
) -> Option<Result<(), NotaResult>> {
    let id = device_id(engine, track, slot)?;
    let host = engine.hosted.node(id)?;
    let Some(info) = host.info().parameters.get(index) else {
        return Some(Err(NotaResult::InvalidArg));
    };
    let parameter = info.id;
    let native = info.min + (info.max - info.min) * value;
    Some(edit_ready_state(engine, track, slot, id, None, |host| {
        host.set_parameter(parameter, native)
    }))
}

fn edit_ready_state(
    engine: &mut Engine,
    track: i32,
    slot: i32,
    id: u64,
    replacement: Option<&PluginState>,
    edit: impl FnOnce(&mut PluginHost) -> Result<(), PluginError>,
) -> Result<(), NotaResult> {
    let row = engine.hosted.nodes.get_mut(&id).expect("managed plugin");
    let State::Ready(host) = &mut row.state else {
        return Err(NotaResult::InvalidArg);
    };
    let prior = if matches!(row.source, Source::Binary(_)) {
        match host.save_state() {
            Ok(state) => Some(state),
            Err(error) => {
                let prior = row.editor_state.clone();
                fault_after_state_error(engine, track, slot, id, prior, error);
                return Err(NotaResult::Unknown);
            }
        }
    } else {
        None
    };
    let next = edit(host).and_then(|()| {
        if prior.is_none() {
            Ok(None)
        } else if let Some(state) = replacement {
            Ok(Some(state.clone()))
        } else {
            host.save_state().map(Some)
        }
    });
    let result = next.map_err(|_| NotaResult::Unknown).and_then(|state| {
        if let Some(state) = state {
            device::persist_effect_state(engine, track, slot, state.as_bytes())?;
        }
        Ok(())
    });
    let row = engine.hosted.nodes.get_mut(&id).expect("managed plugin");
    if result.is_ok() {
        row.editor_state = None;
        row.pending_state = None;
    } else if let Some(prior) = prior
        && let State::Ready(host) = &mut row.state
        && let Err(error) = host.restore_state(&prior)
    {
        fault_after_state_error(engine, track, slot, id, Some(prior), error);
    }
    engine.hosted.invalidate();
    result
}

fn saved_effect_state(
    engine: &Engine,
    track: i32,
    slot: i32,
    id: PluginId,
) -> Result<Option<PluginState>, NotaResult> {
    let row = device_row(engine, track, slot).ok_or(NotaResult::InvalidArg)?;
    let bytes = device::read_blob(engine.document(), row, "state", PluginState::MAX_BYTES)
        .ok_or(NotaResult::InvalidArg)?;
    parse_live_state(id, &bytes)
}

fn fault_after_state_error(
    engine: &mut Engine,
    track: i32,
    slot: i32,
    id: u64,
    prior: Option<PluginState>,
    error: PluginError,
) {
    let prior = prior.or_else(|| {
        saved_effect_state(engine, track, slot, engine.hosted.nodes[&id].source.id())
            .ok()
            .flatten()
    });
    let row = engine.hosted.nodes.get_mut(&id).expect("managed plugin");
    row.pending_state = prior;
    row.editor_fault(error);
    engine.hosted.invalidate();
}

pub(super) fn status_runtime(engine: &Engine, track: i32, slot: i32) -> Option<(i32, i32, &str)> {
    let row = device_row(engine, track, slot)?;
    device_id(engine, track, slot)
        .and_then(|id| engine.hosted.state(id))
        .or_else(|| {
            track_effect::requires_attachment(row).then_some((
                4,
                6,
                "Approve and attach the saved effect to load it",
            ))
        })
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
    let effect = json!({"builtinKind":-1,"pluginId":STOCK_ID});
    let index = device::append_effect(engine, track, effect).ok()?;
    let id = device_id(engine, track, index)?;
    let rate = engine.sample_rate();
    // An inserted row remains addressable as a visible failed load if spawning fails.
    let worker = engine.hosted.worker.clone()?;
    let _ = engine
        .hosted
        .enqueue(id, Source::Stock(worker), entry.name.clone(), rate, None);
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
            || engine.hosted.has_current_nodes(
                engine.document(),
                &engine.routing_identities,
                &engine.ordered_track_ids(),
                None,
            )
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
    let mut current = HashSet::new();
    let mut editors = Vec::new();
    let mut loading = Vec::new();
    for (id, node, index) in keys(engine.document(), &engine.routing_identities, &tracks) {
        if let Some(instance) = engine.hosted.nodes.get(&id)
            && instance
                .source
                .matches(slot(engine.document().manifest(), node, index))
        {
            current.insert(id);
            if engine.runtime.has_output() && matches!(instance.state, State::Loading { .. }) {
                loading.push(id);
            }
            if instance.editor_needs_save() {
                let track = match node {
                    NodeId::Master => MASTER_TRACK_ID,
                    NodeId::Track(ordinal) => tracks[ordinal],
                };
                editors.push((id, track, index as i32));
            }
        }
    }
    let top = engine.hosted.service(&current);
    loading.retain(|id| {
        engine
            .hosted
            .nodes
            .get(id)
            .is_some_and(|instance| matches!(instance.state, State::Ready(_)))
    });
    if !loading.is_empty() && engine.refresh_automation_view(false).is_err() {
        // The existing graph still bypasses these slots. Preserve the state for a retry.
        for id in loading {
            if let Some(instance) = engine.hosted.nodes.get_mut(&id)
                && let State::Ready(host) = &mut instance.state
            {
                instance.pending_state = host.save_state().ok();
                instance.editor_fault(PluginError::InvalidRequest(
                    "could not activate the live effect",
                ));
            }
        }
        engine.hosted.invalidate();
    }
    for (id, track, index) in editors {
        let _ = persist_editor_state(engine, id, track, index);
    }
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
        let node = engine.hosted.nodes.get(&id).ok_or(NotaResult::InvalidArg)?;
        let saved = if action == 3
            && matches!(node.state, State::Failed { .. })
            && matches!(node.source, Source::Binary(_))
            && node.pending_state.is_none()
        {
            saved_effect_state(engine, track, slot, node.source.id())?
        } else {
            None
        };
        let node = engine.hosted.nodes.get_mut(&id).expect("checked instance");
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
            (3, State::Failed { .. }) if node.source.check() => {
                if saved.is_some() {
                    node.pending_state = saved;
                }
                node.start()?;
            }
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
        if direct_is_live(engine, track, slot) {
            return Err(NotaResult::AudioDevice);
        }
        if let Some(host) = attached(engine, track, slot) {
            host.set_automatic_sleep(mode == 0)
                .map_err(|_| NotaResult::Unknown)?;
        }
        engine
            .hosted
            .sleep
            .entry(id)
            .or_default()
            .store(mode == 1, Ordering::Relaxed);
        engine.runtime.sleep_inhibited.store(
            engine.hosted.sleep_inhibited(),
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
            .map_or(0, |never| i32::from(never.load(Ordering::Relaxed)))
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
        if direct_is_live(engine, track, slot) {
            return Err(NotaResult::AudioDevice);
        }
        let instance = engine
            .hosted
            .nodes
            .get_mut(&id)
            .ok_or(NotaResult::InvalidArg)?;
        if !instance.source.check() {
            return Err(NotaResult::InvalidArg);
        }
        let State::Ready(host) = &mut instance.state else {
            return Err(NotaResult::InvalidArg);
        };
        let open = |host: &mut PluginHost| {
            host.service_editor(&plugin_editor::claims())
                .and_then(|_| host.open_editor())
                .map_err(|_| NotaResult::Unknown)
        };
        if matches!(instance.source, Source::Binary(_)) && !instance.editor_open {
            let state = host.save_state().map_err(|_| NotaResult::Unknown)?;
            let mut editor = instance
                .source
                .open(instance.sample_rate, CONTROL_TIMEOUT, true)
                .map_err(|_| NotaResult::Unknown)?;
            editor
                .restore_state(&state)
                .map_err(|_| NotaResult::Unknown)?;
            open(&mut editor)?;
            **host = editor;
        } else {
            open(host)?;
        }
        instance.editor_open = true;
        engine.hosted.invalidate();
        Ok(())
    })
}

fn persist_editor_state(
    engine: &mut Engine,
    id: u64,
    track: i32,
    slot: i32,
) -> Result<(), NotaResult> {
    let Some(saved) = engine
        .hosted
        .nodes
        .get(&id)
        .and_then(|instance| instance.editor_state.clone())
    else {
        return Ok(());
    };
    device::persist_effect_state(engine, track, slot, saved.as_bytes())?;
    if let Some(instance) = engine.hosted.nodes.get_mut(&id) {
        instance.editor_state = None;
    }
    Ok(())
}

fn close_editor(engine: &mut Engine, id: u64, track: i32, slot: i32) -> Result<(), NotaResult> {
    let node = engine
        .hosted
        .nodes
        .get_mut(&id)
        .ok_or(NotaResult::InvalidArg)?;
    let stock = matches!(node.source, Source::Stock(_));
    let mut result = Ok(());
    if node.editor_open || stock {
        let State::Ready(host) = &mut node.state else {
            return Err(NotaResult::InvalidArg);
        };
        let closed = match host.close_editor() {
            Ok(()) => node.service_editor(&plugin_editor::claims()).map(drop),
            Err(_) if stock => return Err(NotaResult::Unknown),
            Err(error) => Err(error),
        };
        if let Err(error) = closed {
            node.editor_fault(error);
            if !stock {
                result = Err(NotaResult::Unknown);
            }
        }
        engine.hosted.invalidate();
    }
    persist_editor_state(engine, id, track, slot)?;
    result
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_plugin_close_editor(
    handle: *mut NotaEngine,
    track: i32,
    slot: i32,
) -> NotaResult {
    change(handle, |engine| {
        let id = device_id(engine, track, slot).ok_or(NotaResult::InvalidArg)?;
        let node = engine.hosted.nodes.get(&id).ok_or(NotaResult::InvalidArg)?;
        if node.editor_state.is_none()
            && (!node.source.check() || !matches!(node.state, State::Ready(_)))
        {
            return Err(NotaResult::InvalidArg);
        }
        close_editor(engine, id, track, slot)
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
        if node.editor_open {
            let changed = match node.service_editor(&plugin_editor::claims()) {
                Ok(changed) => changed,
                Err(error) => {
                    node.editor_fault(error);
                    true
                }
            };
            if changed {
                engine.hosted.invalidate();
            }
        }
        let _ = persist_editor_state(engine, id, track, slot);
        i32::from(
            engine
                .hosted
                .nodes
                .get(&id)
                .is_some_and(|node| node.editor_open),
        )
    })
}

#[cfg(all(test, target_os = "macos"))]
mod stock_freeze_test;

#[test]
fn pendulum_sleep_mode_wakes_one_track_and_follows_a_reorder() {
    use crate::{
        nota_engine_render_device_block, track_instrument::nota_engine_add_pendulum_synth_track,
    };
    use ndms_instruments::{PENDULUM_SCOPE_VALUES, PendulumSnapshot};
    let handle = crate::nota_engine_create();
    let first = nota_engine_add_pendulum_synth_track(handle);
    let second = nota_engine_add_pendulum_synth_track(handle);
    assert_ne!(first, second);
    let process = |blocks| {
        let mut buffer = [1.0; 512];
        for _ in 0..blocks {
            assert_eq!(
                unsafe { nota_engine_render_device_block(handle, buffer.as_mut_ptr(), 256) },
                NotaResult::Ok
            );
            assert_eq!(buffer, [0.; 512]);
        }
    };
    let phase = |id| {
        access(handle, None, None, |engine| {
            let index = engine.track_index(id)?;
            let mut values = [0.; PENDULUM_SCOPE_VALUES];
            engine.instrument_readback()?.scope(index, &mut values);
            Some(PendulumSnapshot::read(&values)?.balls[0].phase)
        })
        .unwrap()
    };
    process(68);
    let stopped = phase(first);
    assert_eq!(phase(second), stopped);
    assert_eq!(
        nota_plugin_set_sleep_mode(handle, second, -1, 1),
        NotaResult::Ok
    );
    assert_eq!(nota_plugin_sleep_mode(handle, second, -1), 1);
    assert_eq!(nota_plugin_sleep_mode(handle, first, -1), 0);
    process(6);
    assert_eq!(phase(first), stopped);
    assert_ne!(phase(second), stopped);
    assert_eq!(
        crate::tracks::nota_engine_move_track(handle, second, 0),
        NotaResult::Ok
    );
    process(70);
    let old = (phase(first), phase(second));
    process(6);
    assert_eq!(phase(first), old.0);
    assert_ne!(phase(second), old.1);
    assert_eq!(
        nota_plugin_set_sleep_mode(handle, second, -1, 0),
        NotaResult::Ok
    );
    process(68);
    let after = phase(second);
    process(4);
    assert_eq!(phase(second), after);
    assert_eq!(
        nota_plugin_set_sleep_mode(handle, second, -1, 1),
        NotaResult::Ok
    );
    assert_eq!(
        unsafe { crate::tracks::nota_engine_remove_tracks(handle, &second, 1) },
        NotaResult::Ok
    );
    assert!(!access(handle, true, true, |engine| engine
        .hosted
        .sleep_inhibited()));
    assert_eq!(nota_plugin_sleep_mode(handle, first, -1), 0);
    crate::nota_engine_destroy(handle);
}
