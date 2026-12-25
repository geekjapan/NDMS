// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::{HashMap, HashSet};
use std::ffi::{CStr, c_char};
use std::fs::{self, Metadata};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

use ndms_engine::custom::CustomPrograms;
use ndms_engine::{HostedOfflineRenderer, NodeId, PreparedOfflineHostedInsert};
use ndms_plugins::{PluginError, PluginHost, PluginId, PluginState};
use ndms_project::ProjectDocument;
use serde_json::{Value, json};

use crate::state::{Engine, MASTER_TRACK_ID};
use crate::tracks::identity::RoutingIdentities;
use crate::{NotaEngine, NotaResult, access, change};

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
struct TrustedWorker {
    path: PathBuf,
    stamp: [u64; 7],
}

impl TrustedWorker {
    fn new(path: &Path) -> Result<Self, NotaResult> {
        if !path.is_absolute() {
            return Err(NotaResult::InvalidArg);
        }
        let path = path.canonicalize().map_err(|_| NotaResult::InvalidArg)?;
        let stamp = Self::stamp(&path)?;
        Ok(Self { path, stamp })
    }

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

    fn check(&self) -> bool {
        Self::stamp(&self.path).is_ok_and(|stamp| stamp == self.stamp)
    }

    fn open(&self, rate: u32, timeout: Duration) -> Result<PluginHost, PluginError> {
        if !self.check() {
            return Err(PluginError::InvalidRequest(
                "approved host executable changed",
            ));
        }
        PluginHost::open(&self.path, PluginId::AppleLowPass, rate, timeout)
    }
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
    nodes: HashMap<u64, Instance>,
    sleep: HashMap<u64, bool>,
    offline: Option<Offline>,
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

    pub(crate) fn has_current_nodes(
        &self,
        document: &ProjectDocument,
        routing: &RoutingIdentities,
        tracks: &[i32],
    ) -> bool {
        keys(document, routing, tracks).any(|(id, _, _)| self.nodes.contains_key(&id))
    }

    pub(super) fn invalidate(&mut self) {
        self.offline = None;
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
        for node in self.nodes.values_mut() {
            if !node.worker.check() && !matches!(node.state, State::Failed { .. }) {
                node.state = State::Failed {
                    reason: 6,
                    detail: "approved host executable changed".into(),
                };
                changed += 1;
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
        if managed.is_empty() {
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
                host.set_automatic_sleep(
                    !instance.editor_open && !self.sleep.get(&id).copied().unwrap_or(false),
                )
                .map_err(|_| NotaResult::Unknown)?;
                inserts.push(
                    PreparedOfflineHostedInsert::new(node, index, host)
                        .map_err(|_| NotaResult::InvalidArg)?,
                );
            }
            let document = document
                .with_manifest(manifest)
                .map_err(|_| NotaResult::InvalidArg)?;
            let renderer =
                HostedOfflineRenderer::prepare_with_custom(&document, rate, inserts, custom)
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
        if worker.is_null() || engine.runtime.running() || engine.hosted.has_nodes() {
            return Err(NotaResult::InvalidArg);
        }
        let worker = unsafe { CStr::from_ptr(worker) }
            .to_str()
            .map_err(|_| NotaResult::InvalidArg)?;
        engine.hosted.worker = Some(TrustedWorker::new(Path::new(worker))?);
        Ok(())
    })
}

fn service(engine: &mut Engine) -> i32 {
    let tracks = (0..engine.track_count() as usize)
        .filter_map(|index| engine.track_id(index))
        .collect::<Vec<_>>();
    let current = keys(engine.document(), &engine.routing_identities, &tracks)
        .map(|(id, _, _)| id)
        .collect::<HashSet<_>>();
    engine.hosted.service(&current)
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
        if let Some(host) = attached(engine, track, slot) {
            host.set_automatic_sleep(mode == 0)
                .map_err(|_| NotaResult::Unknown)?;
        }
        if mode == 0 {
            engine.hosted.sleep.remove(&id);
        } else {
            engine.hosted.sleep.insert(id, true);
        }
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
        engine
            .hosted
            .node(id)
            .ok_or(NotaResult::InvalidArg)?
            .open_editor()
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
        engine
            .hosted
            .node(id)
            .ok_or(NotaResult::InvalidArg)?
            .close_editor()
            .map_err(|_| NotaResult::Unknown)?;
        engine
            .hosted
            .nodes
            .get_mut(&id)
            .expect("managed editor")
            .editor_open = false;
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
        let visible = engine
            .hosted
            .node(id)
            .is_some_and(|host| host.editor_status().is_ok_and(|editor| editor.is_some()));
        if let Some(node) = engine.hosted.nodes.get_mut(&id)
            && node.editor_open != visible
        {
            node.editor_open = visible;
            engine.hosted.invalidate();
        }
        i32::from(visible)
    })
}
