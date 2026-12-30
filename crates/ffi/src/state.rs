// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    ffi::CString,
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicI64, Ordering},
    },
};

use ndms_engine::{
    EffectId, HostClick, InstrumentParameterEdit, ModulatorObservers, NodeId, PanLaw, Renderer,
    ScopeObserver, ScopeSample, StreamingPolicy, ValueObserver,
};
use ndms_instruments::{MosaicSourceKey, MosaicZoneAsset};
use ndms_media::{Audio, DiskAudio};
use ndms_project::ProjectDocument;
use ndms_transport::TempoMap;
use serde_json::{Value, json};

use crate::transport::ClockPosition;

use crate::{
    NotaClipInfo, NotaResult, NotaTrackInfo,
    automation::write::WriteState,
    cv_identity::CvIdentities,
    freeze::{FreezeTimings, FrozenPlayback},
    gestures::{Key as MixKey, SavedValue as MixValue, Values as MixValues},
    history::{Cancel, History},
    mixer::Meters,
    runtime::GraphClock,
    tracks::identity::RoutingIdentities,
    transport::placement::{flat_bpm, place_audio_track, warped},
};

use crate::tracks::send_history::{self, SendChanges};

pub(crate) const MASTER_TRACK_ID: i32 = 1_000_000;
// The rate-less offline ABI inherits Nota's initial transport rate.
const DEFAULT_RATE: f64 = 44_100.0;
pub(crate) const CLIP_SAMPLE_INSTANCE: &str = "ndmsSampleInstance";

pub(crate) fn allocate_sample_id() -> Result<i64, NotaResult> {
    static NEXT: AtomicI64 = AtomicI64::new(1);
    NEXT.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
        .map_err(|_| NotaResult::Unknown)
}

fn inherit_staged_states(value: &Value, live: &ProjectDocument, snapshot: &mut ProjectDocument) {
    match value {
        Value::String(reference) => snapshot.inherit_staged_plugin_state(live, reference),
        Value::Array(entries) => {
            for value in entries {
                inherit_staged_states(value, live, snapshot);
            }
        }
        Value::Object(entries) => {
            for value in entries.values() {
                inherit_staged_states(value, live, snapshot);
            }
        }
        _ => {}
    }
}

#[derive(Clone, Default)]
struct Track {
    id: i32,
    structural_revision: u64,
    rhythm_revision: u32,
    mute_before_solo: bool,
    orphaned_main_output: Option<i32>,
    orphaned_midi_sources: Vec<(usize, i32)>,
}

const DIRECT_EFFECT_DIGEST: &str = "ndmsPluginDigest";

fn direct_effects<'a>(
    document: &'a ProjectDocument,
    tracks: &'a [Track],
    routing: &'a RoutingIdentities,
) -> impl Iterator<Item = (u64, NodeId, usize, &'a Value)> {
    let manifest = document.manifest();
    let owners = tracks
        .iter()
        .enumerate()
        .map(|(index, track)| (track.id, NodeId::Track(index), &manifest["tracks"][index]));
    std::iter::once((MASTER_TRACK_ID, NodeId::Master, &manifest["master"]))
        .chain(owners)
        .flat_map(move |(track, node, row)| {
            row["devices"]
                .as_array()
                .into_iter()
                .flatten()
                .enumerate()
                .filter(|(_, device)| {
                    device["builtinKind"].as_i64() == Some(-1)
                        && device["pluginId"].is_string()
                        && device[DIRECT_EFFECT_DIGEST].is_array()
                })
                .filter_map(move |(slot, device)| {
                    let id = routing.query(track, -1, -1, 1, i32::try_from(slot).ok()?)?;
                    Some((id, node, slot, device))
                })
        })
}

fn same_direct_effect(before: &Value, now: &Value) -> bool {
    before["pluginId"] == now["pluginId"]
        && before[DIRECT_EFFECT_DIGEST] == now[DIRECT_EFFECT_DIGEST]
}

pub(crate) struct SampleAsset {
    pub(crate) id: i64,
    pub(crate) path: PathBuf,
    pub(crate) storage: SampleStorage,
    pub(crate) channels: u16,
}

pub(crate) enum SampleStorage {
    Memory(Arc<Audio>),
    Disk(
        Arc<DiskAudio>,
        Arc<crate::sample_loading::overview::Overview>,
    ),
}

impl SampleAsset {
    pub(crate) fn frame_count(&self) -> usize {
        match &self.storage {
            SampleStorage::Memory(audio) => audio.frames.len(),
            SampleStorage::Disk(audio, _) => audio.frames,
        }
    }

    pub(crate) fn sample_rate(&self) -> u32 {
        match &self.storage {
            SampleStorage::Memory(audio) => audio.sample_rate,
            SampleStorage::Disk(audio, _) => audio.sample_rate,
        }
    }

    pub(crate) fn is_streaming(&self) -> bool {
        matches!(&self.storage, SampleStorage::Disk(..))
    }

    pub(crate) fn overview(&self) -> Option<&crate::sample_loading::overview::Overview> {
        match &self.storage {
            SampleStorage::Memory(_) => None,
            SampleStorage::Disk(_, overview) => Some(overview),
        }
    }

    pub(crate) fn resident_bytes(&self) -> usize {
        match &self.storage {
            SampleStorage::Memory(audio) => audio
                .frames
                .capacity()
                .saturating_mul(size_of::<[f32; 2]>()),
            SampleStorage::Disk(_, overview) => overview.resident_bytes(),
        }
    }

    pub(crate) fn pcm(
        &self,
        range: std::ops::Range<usize>,
    ) -> Result<Cow<'_, [[f32; 2]]>, NotaResult> {
        if range.start > range.end || range.end > self.frame_count() {
            return Err(NotaResult::InvalidArg);
        }
        match &self.storage {
            SampleStorage::Memory(audio) => Ok(Cow::Borrowed(&audio.frames[range])),
            SampleStorage::Disk(..) => {
                let mut frames = Vec::new();
                frames
                    .try_reserve_exact(range.len())
                    .map_err(|_| NotaResult::Unknown)?;
                frames.resize(range.len(), [0.0; 2]);
                if self.read_frames(range.start, &mut frames)? != range.len() {
                    return Err(NotaResult::Unknown);
                }
                Ok(Cow::Owned(frames))
            }
        }
    }

    pub(crate) fn read_frames(
        &self,
        start: usize,
        out: &mut [[f32; 2]],
    ) -> Result<usize, NotaResult> {
        match &self.storage {
            SampleStorage::Memory(audio) => {
                let length = audio.frames.len().saturating_sub(start).min(out.len());
                if length != 0 {
                    out[..length].copy_from_slice(&audio.frames[start..start + length]);
                }
                Ok(length)
            }
            SampleStorage::Disk(audio, _) => audio
                .read_frames(start, out)
                .map_err(|_| NotaResult::Unknown),
        }
    }
}

struct PendingSample {
    asset: Arc<SampleAsset>,
    allocated: bool,
}

#[derive(Clone)]
pub(crate) struct Snapshot {
    document: ProjectDocument,
    tracks: Vec<Track>,
    structural: bool,
    mix: MixValues,
    sends: SendChanges,
    cv_identities: Arc<CvIdentities>,
    next_modulator_ids: Arc<HashMap<i32, i32>>,
    routing_identities: Arc<RoutingIdentities>,
    rack_grains: Arc<crate::rack::grain::Bindings>,
    rack_checkpoint: Option<Arc<RackCheckpoint>>,
    authored_effect_states: HashSet<u64>,
    freeze_timings: FreezeTimings,
}

enum RendererHandoff {
    Session(Renderer),
    ExternalRoutes(Renderer),
    SceneInserted(Renderer, usize),
    SampleRate(Renderer),
    Sound(Renderer, SoundEdit),
}

#[derive(Clone, Copy)]
enum SoundEdit {
    Clips,
    MidiNotes,
    Instrument(usize),
    InstrumentParameter(InstrumentParameterEdit),
}

enum PendingEdit<'a> {
    ModulatorAdded,
    SoftwareTempoWrite,
    FrozenTiming(FreezeTimings),
    Sample(&'a SampleAsset),
    InstrumentParameter(InstrumentParameterEdit),
}

#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
struct HostedBlock<'a> {
    renderer: &'a mut ndms_engine::HostedOfflineRenderer,
    freeze: &'a mut crate::freeze::FreezeState,
    meters: &'a mut Meters,
}

struct RackCheckpoint {
    document: ProjectDocument,
    tracks: Vec<Track>,
    routing: Arc<RoutingIdentities>,
}

pub(crate) struct Engine {
    pub(crate) automation_write: WriteState,
    document: ProjectDocument,
    revision: u64,
    tracks: Vec<Track>,
    next_track_id: i32,
    samples: HashMap<PathBuf, Arc<SampleAsset>>,
    pub(crate) rack_sampler_assets: crate::rack::sampler_assets::Assets,
    mosaic_samples: HashMap<MosaicSourceKey, Arc<SampleAsset>>,
    generated_samples: Vec<tempfile::TempDir>,
    clip_sample_instances: HashMap<i64, Arc<SampleAsset>>,
    next_take_id: i32,
    next_cv_id: u64,
    cv_identities: Arc<CvIdentities>,
    pub(crate) routing_identities: Arc<RoutingIdentities>,
    pub(crate) routing_activity: crate::routing_activity::RoutingActivity,
    pub(crate) rack_grains: Arc<crate::rack::grain::Bindings>,
    section_names: Vec<Option<CString>>,
    tempo: TempoMap,
    renderer: Option<Renderer>,
    imported_graph: Option<(u64, Box<Renderer>)>,
    continued_scope_history: Option<(u64, Vec<ModulatorObservers>)>,
    gate_renderer: Option<RendererHandoff>,
    simulated_hybrid_revision: Option<u64>,
    simulated_device: bool,
    /// Length of the call that starts with the next frame. Nota renders it as one block.
    pub(crate) call: Option<usize>,
    insert_continuation: Option<(Renderer, EffectId, ndms_engine::InsertContinuation)>,
    rate: f64,
    position: ClockPosition,
    /// The clock of a landed scene that the managed transport has not read yet.
    scene_clock: Option<ndms_engine::SceneClockChange>,
    stop_anchor: ClockPosition,
    pending_seek: bool,
    rewind_at_render: bool,
    playing: bool,
    offline_mode: bool,
    published_before_command: Option<(f64, bool)>,
    pub(crate) history: History<Snapshot>,
    pub(crate) render_workers: ndms_engine::RenderWorkers,
    pub(crate) meters: Meters,
    pub(crate) audio: crate::audio::AudioState,
    pub(crate) gamepad: crate::gamepad::Gamepad,
    pub(crate) sample_loading: crate::sample_loading::SampleLoading,
    pub(crate) warp_build: crate::warp_auto::build::WarpBuild,
    pub(crate) audition_cache: crate::audition::AuditionCache,
    pub(crate) twin_editors: HashMap<u64, crate::track_instrument::twin::Editor>,
    pub(crate) mosaic_status: crate::track_instrument::mosaic::MosaicStatusCache,
    pub(crate) runtime: crate::runtime::Runtime,
    #[cfg(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    pub(crate) hosted: crate::plugin_host::Runtime,
    pub(crate) custom: crate::custom::CustomState,
    pub(crate) preset_tags: crate::custom::PresetTags,
    pub(crate) device_clipboard: crate::device_links::Clipboard,
    pub(crate) freeze: crate::freeze::FreezeState,
    pub(crate) live_midi: crate::live_midi::LiveMidi,
    pub(crate) recording: crate::recording::RecordingState,
    pub(crate) transport_runtime: crate::transport::Runtime,
    pub(crate) note_expressions: Vec<Vec<crate::track_clip::NotaExprPoint>>,
    pub(crate) track_clipboard: Option<crate::tracks::TrackClipboard>,
    pub(crate) clip_clipboard: crate::clips::Clipboard,
    pub(crate) track_io: crate::track_io::Runtime,
    next_modulator_ids: Arc<HashMap<i32, i32>>,
    mix_gestures: HashMap<i32, (u64, usize, MixValues)>,
    next_mix_gesture: i32,
}

impl Engine {
    pub(crate) fn new() -> Self {
        let document = ProjectDocument::new();
        let tempo = TempoMap::from_manifest(document.manifest()).expect("valid empty project");
        let routing_identities = Arc::new(RoutingIdentities::default().reconcile(&document, &[]));
        Self {
            document,
            automation_write: WriteState::default(),
            revision: 0,
            tracks: Vec::new(),
            next_track_id: 1,
            samples: HashMap::new(),
            rack_sampler_assets: Default::default(),
            mosaic_samples: HashMap::new(),
            generated_samples: Vec::new(),
            clip_sample_instances: HashMap::new(),
            next_take_id: 1,
            next_cv_id: 1,
            cv_identities: Arc::default(),
            routing_identities,
            routing_activity: Default::default(),
            rack_grains: Arc::default(),
            section_names: Vec::new(),
            tempo,
            renderer: None,
            imported_graph: None,
            continued_scope_history: None,
            gate_renderer: None,
            simulated_hybrid_revision: None,
            simulated_device: false,
            call: None,
            insert_continuation: None,
            rate: DEFAULT_RATE,
            position: ClockPosition::default(),
            scene_clock: None,
            stop_anchor: ClockPosition::default(),
            pending_seek: false,
            rewind_at_render: false,
            playing: false,
            offline_mode: false,
            published_before_command: None,
            history: History::default(),
            render_workers: Default::default(),
            meters: Meters::default(),
            audio: crate::audio::AudioState::configured(),
            gamepad: crate::gamepad::Gamepad::default(),
            sample_loading: crate::sample_loading::SampleLoading::default(),
            warp_build: Default::default(),
            audition_cache: Default::default(),
            twin_editors: HashMap::new(),
            mosaic_status: crate::track_instrument::mosaic::MosaicStatusCache::default(),
            runtime: crate::runtime::Runtime::default(),
            #[cfg(any(
                unix,
                all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
            ))]
            hosted: Default::default(),
            custom: crate::custom::CustomState::default(),
            preset_tags: crate::custom::PresetTags::default(),
            device_clipboard: crate::device_links::Clipboard::default(),
            freeze: crate::freeze::FreezeState::default(),
            live_midi: crate::live_midi::LiveMidi::default(),
            recording: crate::recording::RecordingState::default(),
            transport_runtime: crate::transport::Runtime::default(),
            note_expressions: Vec::new(),
            track_clipboard: None,
            clip_clipboard: crate::clips::Clipboard::default(),
            track_io: crate::track_io::Runtime::default(),
            next_modulator_ids: Arc::default(),
            mix_gestures: HashMap::new(),
            next_mix_gesture: 1,
        }
    }

    pub(crate) fn reset(&mut self) {
        let Some(revision) = self.revision.checked_add(1) else {
            return;
        };
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        self.stop_hosted_output();
        let next_take = self.next_take_id;
        let next_cv = self.next_cv_id;
        let next_mix_gesture = self.next_mix_gesture;
        let rate = self.rate;
        let offline_mode = self.offline_mode;
        let mut history = std::mem::take(&mut self.history);
        let audio = std::mem::take(&mut self.audio);
        let gamepad = std::mem::take(&mut self.gamepad);
        let sample_loading = std::mem::take(&mut self.sample_loading);
        let mut runtime = std::mem::take(&mut self.runtime);
        let preset_tags = std::mem::take(&mut self.preset_tags);
        let track_io = std::mem::take(&mut self.track_io);
        let mut transport_runtime = std::mem::take(&mut self.transport_runtime);
        transport_runtime.reset_project();
        let expressions = std::mem::take(&mut self.note_expressions);
        let live_midi = self.live_midi.project_reset();
        let kept_device_automation = self.clip_clipboard.last_move_kept_device_automation;
        history.clear();
        let mut fresh = Self::new();
        fresh.render_workers = std::mem::take(&mut self.render_workers);
        fresh.document = crate::transport::preserve_loop(fresh.document, &self.document);
        *self = fresh;
        self.revision = revision;
        // A fresh project restarts track IDs. Routing identities and managed generations do not.
        self.next_take_id = next_take;
        self.next_cv_id = next_cv;
        self.next_mix_gesture = next_mix_gesture;
        self.rate = rate;
        self.offline_mode = offline_mode;
        self.history = history;
        self.audio = audio;
        self.gamepad = gamepad;
        self.sample_loading = sample_loading;
        let activity = runtime.has_output().then(|| self.routing_activity_plan());
        runtime.reset(&self.document, &self.warp_build, activity);
        self.runtime = runtime;
        self.preset_tags = preset_tags;
        self.track_io = track_io;
        self.transport_runtime = transport_runtime;
        self.note_expressions = expressions;
        self.live_midi = live_midi;
        self.clip_clipboard.last_move_kept_device_automation = kept_device_automation;
    }

    pub(crate) fn add_track(&mut self) -> Option<i32> {
        self.add_track_row(json!({
            "type": 0, "volume": 1.0, "pan": 0.0, "audioClips": [],
            "inputFirst": 1, "inputWidth": 1,
        }))
        .ok()
    }

    pub(crate) fn add_track_row(&mut self, row: Value) -> Result<i32, NotaResult> {
        if !row.is_object()
            || row["audioClips"]
                .as_array()
                .is_some_and(|clips| !clips.is_empty())
        {
            return Err(NotaResult::InvalidArg);
        }
        let (_, ids) = self.edit_tracks(true, |existing, order| {
            let mut manifest = existing.manifest().clone();
            manifest["tracks"]
                .as_array_mut()
                .ok_or(NotaResult::InvalidArg)?
                .push(row);
            order.push(None);
            Ok((
                existing
                    .with_manifest(manifest)
                    .map_err(|_| NotaResult::InvalidArg)?,
                (),
            ))
        })?;
        ids.last().copied().ok_or(NotaResult::Unknown)
    }

    pub(crate) fn remove_track(&mut self, id: i32) -> Result<(), NotaResult> {
        crate::tracks::remove_single(self, id)
    }

    pub(crate) fn add_audio(&mut self, id: i32, path: &Path, beat: f64) -> Option<i32> {
        let index = self.track_index(id)?;
        if !beat.is_finite() || beat < 0.0 {
            return None;
        }
        let pending = self.sample_candidate(path, false).ok()?;
        let alias = if pending.allocated {
            None
        } else {
            self.clip_sample_instances.try_reserve(1).ok()?;
            Some((allocate_sample_id().ok()?, Arc::clone(&pending.asset)))
        };
        let first_resident = self.samples.is_empty() && !pending.asset.is_streaming();
        let rate = pending.asset.sample_rate();
        let clip_index = self
            .edit_sample_value(pending, |manifest, sample| {
                let clip_field = &mut manifest["tracks"][index]["audioClips"];
                if clip_field.is_null() {
                    *clip_field = json!([]);
                }
                let clips = clip_field.as_array_mut().ok_or(NotaResult::InvalidArg)?;
                let clip = i32::try_from(clips.len()).map_err(|_| NotaResult::InvalidArg)?;
                let name = sample.path.to_str().ok_or(NotaResult::InvalidArg)?;
                let mut row = json!({"sample": name, "startBeat": beat, "active": true});
                if let Some((id, _)) = &alias {
                    row[CLIP_SAMPLE_INSTANCE] = json!(id);
                }
                clips.push(row);
                Ok(clip)
            })
            .ok()?;
        if let Some((id, asset)) = alias {
            self.clip_sample_instances.insert(id, asset);
        }
        if first_resident {
            self.prepare_import(rate);
        }
        Some(clip_index)
    }

    // Prepare the first resident import before playback, without rebuilding on each clip
    // in a batch or starting devices, streaming or session work during import.
    fn prepare_import(&mut self, source_rate: u32) {
        let manifest = self.document.manifest();
        let empty = |value: &Value| value.as_array().is_none_or(Vec::is_empty);
        if self.runtime.has_output()
            || self.playing
            || self.recording.active()
            || self.recording.monitor.enabled()
            || self.gate_renderer.is_some()
            || !empty(&manifest["master"]["devices"])
            || self
                .document
                .arrangement_sample_references()
                .nth(1)
                .is_some()
            || self.tracks.iter().enumerate().any(|(i, track)| {
                let row = &manifest["tracks"][i];
                row["type"] != 0
                    || !empty(&row["devices"])
                    || !empty(&row["sessionSlots"])
                    || self.freeze.contains(track.id)
            })
        {
            return;
        }
        let rate = if self.offline_mode {
            self.rate
        } else {
            f64::from(source_rate)
        };
        if let Ok(graph) = Renderer::prepare(&self.document, rate) {
            self.imported_graph = Some((self.revision, Box::new(graph)));
        }
    }

    pub(crate) fn clip_sample_id(&self, clip: &Value, source: &SampleAsset) -> i64 {
        clip[CLIP_SAMPLE_INSTANCE]
            .as_i64()
            .filter(|id| {
                self.clip_sample_instances
                    .get(id)
                    .is_some_and(|asset| asset.id == source.id && asset.path == source.path)
            })
            .unwrap_or(source.id)
    }

    pub(crate) fn add_prepared_audio_clip(
        &mut self,
        id: i32,
        prepared: ndms_project::PreparedAudio,
        beat: f64,
    ) -> Result<i32, NotaResult> {
        if self.runtime.has_output() {
            return Err(NotaResult::AlreadyRunning);
        }
        let track = self.track_index(id).ok_or(NotaResult::InvalidArg)?;
        if !beat.is_finite() {
            return Err(NotaResult::InvalidArg);
        }
        let position = self.tempo.sample_at(beat, self.rate);
        if !position.is_finite() || position.abs() > (1_u64 << 53) as f64 {
            return Err(NotaResult::InvalidArg);
        }
        let path = prepared.path().to_path_buf();
        let new_asset = !self.samples.contains_key(&path);
        let asset = if new_asset {
            self.samples
                .try_reserve(1)
                .map_err(|_| NotaResult::Unknown)?;
            Some(Arc::new(SampleAsset {
                id: allocate_sample_id()?,
                path: path.clone(),
                storage: SampleStorage::Memory(Arc::clone(prepared.audio())),
                channels: prepared.channels(),
            }))
        } else {
            None
        };
        let revision = self.revision.checked_add(1).ok_or(NotaResult::Unknown)?;
        let (document, clip) = self
            .document
            .with_prepared_audio_clip(track, prepared, beat)
            .map_err(|_| NotaResult::InvalidArg)?;
        let clip = i32::try_from(clip).map_err(|_| NotaResult::InvalidArg)?;

        // This typed append changes one arrangement track without touching routing or timing.
        // The offline graph is rebuilt lazily when rendering resumes.
        let previous = self.checkpoint();
        self.document = document;
        self.revision = revision;
        self.tracks[track].structural_revision = revision;
        self.renderer = None;
        self.imported_graph = None;
        self.meters.clear();
        if let Some(asset) = asset {
            self.samples.insert(path, asset);
        }
        self.record(previous);
        Ok(clip)
    }

    pub(crate) fn add_streamed_import(
        &mut self,
        id: i32,
        staged: ndms_project::StreamedAudio,
        overview: Arc<crate::sample_loading::overview::Overview>,
        beat: f64,
    ) -> Result<i32, NotaResult> {
        if self.runtime.has_output() {
            return Err(NotaResult::AlreadyRunning);
        }
        let track = self.track_index(id).ok_or(NotaResult::InvalidArg)?;
        let position = self.tempo.sample_at(beat, self.rate);
        if !position.is_finite() || position.abs() > (1_u64 << 53) as f64 {
            return Err(NotaResult::InvalidArg);
        }
        let path = staged.path().to_path_buf();
        let allocated = !self.samples.contains_key(&path);
        let asset = if let Some(asset) = self.samples.get(&path) {
            Arc::clone(asset)
        } else {
            self.samples
                .try_reserve(1)
                .map_err(|_| NotaResult::Unknown)?;
            Arc::new(SampleAsset {
                id: allocate_sample_id()?,
                path: path.clone(),
                storage: SampleStorage::Disk(Arc::clone(staged.source()), overview),
                channels: staged.source().channels,
            })
        };
        let granted = self.document.with_staged_streamed_audio(staged);
        let mut manifest = granted.manifest().clone();
        let row = &mut manifest["tracks"][track];
        if row["type"].as_i64() != Some(0) {
            return Err(NotaResult::InvalidArg);
        }
        let clips = &mut row["audioClips"];
        if clips.is_null() {
            *clips = json!([]);
        }
        let clips = clips.as_array_mut().ok_or(NotaResult::InvalidArg)?;
        let index = i32::try_from(clips.len()).map_err(|_| NotaResult::InvalidArg)?;
        clips.push(json!({"sample": path, "startBeat": beat, "active": true}));
        let document = granted
            .with_manifest(manifest)
            .map_err(|_| NotaResult::InvalidArg)?;
        let ids = self.ordered_track_ids();
        self.commit_authoring_edit(
            true,
            document,
            &ids,
            Arc::clone(&self.cv_identities),
            Some(PendingEdit::Sample(&asset)),
            None,
        )?;
        self.commit_sample(PendingSample { asset, allocated });
        Ok(index)
    }

    pub(crate) fn edit_with_sample<T>(
        &mut self,
        path: &Path,
        edit: impl FnOnce(&mut Value, &SampleAsset) -> Result<T, NotaResult>,
    ) -> Result<T, NotaResult> {
        let pending = self.sample_candidate(path, false)?;
        self.edit_sample_value(pending, edit)
    }

    pub(crate) fn edit_with_resident_sample<T>(
        &mut self,
        path: &Path,
        edit: impl FnOnce(&mut Value, &SampleAsset) -> Result<T, NotaResult>,
    ) -> Result<T, NotaResult> {
        let pending = self.sample_candidate(path, true)?;
        self.edit_sample_value(pending, edit)
    }

    fn edit_sample_value<T>(
        &mut self,
        pending: PendingSample,
        edit: impl FnOnce(&mut Value, &SampleAsset) -> Result<T, NotaResult>,
    ) -> Result<T, NotaResult> {
        self.edit_pending_sample(pending, |document, sample| {
            let mut manifest = document.manifest().clone();
            let result = edit(&mut manifest, sample)?;
            let next_document = document
                .with_manifest(manifest)
                .map_err(|_| NotaResult::InvalidArg)?;
            Ok((next_document, result))
        })
    }

    pub(crate) fn edit_with_sample_document<T>(
        &mut self,
        path: &Path,
        resident_only: bool,
        edit: impl FnOnce(&ProjectDocument, &SampleAsset) -> Result<(ProjectDocument, T), NotaResult>,
    ) -> Result<T, NotaResult> {
        let pending = self.sample_candidate(path, resident_only)?;
        self.edit_pending_sample(pending, edit)
    }

    fn edit_pending_sample<T>(
        &mut self,
        pending: PendingSample,
        edit: impl FnOnce(&ProjectDocument, &SampleAsset) -> Result<(ProjectDocument, T), NotaResult>,
    ) -> Result<T, NotaResult> {
        let granted = Self::grant_sample(&self.document, &pending.asset)?;
        let (document, result) = edit(&granted, &pending.asset)?;
        let ids = self.tracks.iter().map(|track| track.id).collect::<Vec<_>>();
        self.commit_authoring_edit(
            true,
            document,
            &ids,
            Arc::clone(&self.cv_identities),
            Some(PendingEdit::Sample(&pending.asset)),
            None,
        )?;
        self.commit_sample(pending);
        Ok(result)
    }

    pub(crate) fn edit_with_generated_audio<T>(
        &mut self,
        audio: &Audio,
        channels: u16,
        edit: impl FnOnce(&mut Value, &SampleAsset) -> Result<T, NotaResult>,
    ) -> Result<T, NotaResult> {
        self.edit_generated(std::iter::once((audio, channels)), |manifest, assets| {
            edit(manifest, &assets[0])
        })
    }

    pub(crate) fn edit_with_generated_audios<T>(
        &mut self,
        audio: &[(Audio, u16)],
        edit: impl FnOnce(&mut Value, &[Arc<SampleAsset>]) -> Result<T, NotaResult>,
    ) -> Result<T, NotaResult> {
        self.edit_generated(
            audio.iter().map(|(audio, channels)| (audio, *channels)),
            edit,
        )
    }

    fn edit_generated<'a, T>(
        &mut self,
        audio: impl ExactSizeIterator<Item = (&'a Audio, u16)>,
        edit: impl FnOnce(&mut Value, &[Arc<SampleAsset>]) -> Result<T, NotaResult>,
    ) -> Result<T, NotaResult> {
        if audio.len() == 0 {
            return Err(NotaResult::InvalidArg);
        }
        self.generated_samples
            .try_reserve(1)
            .map_err(|_| NotaResult::Unknown)?;
        self.samples
            .try_reserve(audio.len())
            .map_err(|_| NotaResult::Unknown)?;
        let root = tempfile::tempdir().map_err(|_| NotaResult::Unknown)?;
        let mut document = self.document.clone();
        let mut assets = Vec::with_capacity(audio.len());
        for (index, (audio, channels)) in audio.enumerate() {
            let path = root.path().join(format!("sample-{index}.wav"));
            audio
                .write_wav_with_channels(&path, channels)
                .map_err(|_| NotaResult::Unknown)?;
            let path = fs::canonicalize(path).map_err(|_| NotaResult::Unknown)?;
            let asset = Arc::new(SampleAsset {
                id: allocate_sample_id()?,
                path,
                storage: SampleStorage::Memory(Arc::new(audio.clone())),
                channels,
            });
            document = Self::grant_sample(&document, &asset)?;
            assets.push(asset);
        }
        let mut manifest = document.manifest().clone();
        let result = edit(&mut manifest, &assets)?;
        let document = document
            .with_manifest(manifest)
            .map_err(|_| NotaResult::InvalidArg)?;
        self.edit_document(true, |_| Ok((document, ())))?;
        for asset in assets {
            self.samples.insert(asset.path.clone(), asset);
        }
        self.generated_samples.push(root);
        Ok(result)
    }

    pub(crate) fn add_track_with_sample(
        &mut self,
        path: &Path,
        make_row: impl FnOnce(&SampleAsset) -> Result<Value, NotaResult>,
    ) -> Result<i32, NotaResult> {
        let pending = self.sample_candidate(path, true)?;
        let row = make_row(&pending.asset)?;
        let (_, ids) = self.edit_tracks(true, |existing, ids| {
            let document = Self::grant_sample(existing, &pending.asset)?;
            let mut manifest = document.manifest().clone();
            manifest["tracks"]
                .as_array_mut()
                .ok_or(NotaResult::InvalidArg)?
                .push(row);
            ids.push(None);
            Ok((
                document
                    .with_manifest(manifest)
                    .map_err(|_| NotaResult::InvalidArg)?,
                (),
            ))
        })?;
        self.commit_sample(pending);
        ids.last().copied().ok_or(NotaResult::Unknown)
    }

    fn grant_sample(
        document: &ProjectDocument,
        sample: &SampleAsset,
    ) -> Result<ProjectDocument, NotaResult> {
        let path = &sample.path;
        let root = path.parent().ok_or(NotaResult::InvalidArg)?;
        match &sample.storage {
            SampleStorage::Memory(audio) => {
                document.with_resident_sample_file(root, path, Arc::clone(audio), sample.channels)
            }
            SampleStorage::Disk(audio, _) => {
                document.with_streamed_sample_file(root, path, Arc::clone(audio))
            }
        }
        .map_err(|_| NotaResult::InvalidArg)
    }

    fn sample_candidate(
        &mut self,
        path: &Path,
        resident_only: bool,
    ) -> Result<PendingSample, NotaResult> {
        let path = fs::canonicalize(path).map_err(|_| NotaResult::InvalidArg)?;
        if path.to_str().is_none() {
            return Err(NotaResult::InvalidArg);
        }
        let fresh = !self.samples.contains_key(&path);
        let asset = if let Some(asset) = self.samples.get(&path) {
            Arc::clone(asset)
        } else {
            let (storage, channels) = self.sample_loading.read(&path, resident_only)?;
            Arc::new(SampleAsset {
                id: allocate_sample_id()?,
                path: path.clone(),
                storage,
                channels,
            })
        };
        if fresh {
            self.samples
                .try_reserve(1)
                .map_err(|_| NotaResult::Unknown)?;
        }
        Ok(PendingSample {
            asset,
            allocated: fresh,
        })
    }

    fn commit_sample(&mut self, pending: PendingSample) {
        if pending.allocated {
            self.samples
                .insert(pending.asset.path.clone(), pending.asset);
        }
    }

    pub(crate) fn sample(&self, id: i64) -> Option<&SampleAsset> {
        self.samples
            .values()
            .chain(self.mosaic_samples.values())
            .find(|sample| sample.id == id)
            .map(Arc::as_ref)
            .or_else(|| self.clip_sample_instances.get(&id).map(Arc::as_ref))
            .or_else(|| self.rack_grains.sample(id))
            .or_else(|| self.rack_sampler_assets.sample(id))
    }

    pub(crate) fn resolve_mosaic_zone_asset(
        &mut self,
        asset: &MosaicZoneAsset,
    ) -> Result<i64, NotaResult> {
        if let Some(sample) = self.mosaic_samples.get(&asset.key) {
            return Ok(sample.id);
        }
        if !matches!(asset.channels, 1 | 2) || asset.audio.frames.is_empty() {
            return Err(NotaResult::InvalidArg);
        }
        let id = allocate_sample_id()?;
        self.mosaic_samples
            .try_reserve(1)
            .map_err(|_| NotaResult::Unknown)?;
        self.mosaic_samples.insert(
            asset.key.clone(),
            Arc::new(SampleAsset {
                id,
                path: asset.key.canonical_path.clone(),
                storage: SampleStorage::Memory(Arc::clone(&asset.audio)),
                channels: asset.channels,
            }),
        );
        Ok(id)
    }

    pub(crate) fn sample_by_path(&self, path: &Path) -> Option<&SampleAsset> {
        self.samples.get(path).map(Arc::as_ref)
    }

    pub(crate) fn streaming_overrides(
        &self,
        document: &ProjectDocument,
        pending: Option<&SampleAsset>,
    ) -> Result<BTreeMap<PathBuf, StreamingPolicy>, NotaResult> {
        let mut overrides = BTreeMap::new();
        let mut streamed_clips = 0;
        if !pending.is_some_and(SampleAsset::is_streaming)
            && !self.samples.values().any(|asset| asset.is_streaming())
        {
            return Ok(overrides);
        }
        let streamed_path = |clip: &Value| {
            let reference = clip["sample"].as_str()?;
            let find = |path: &Path| {
                pending
                    .filter(|asset| asset.path == path)
                    .or_else(|| self.sample_by_path(path))
            };
            let path = Path::new(reference);
            if let Some(asset) = find(path) {
                return asset.is_streaming().then(|| asset.path.clone());
            }
            let resolved = document.resolve_sample(reference).ok()?;
            find(&resolved)
                .filter(|asset| asset.is_streaming())
                .map(|asset| asset.path.clone())
        };
        for track in document.manifest()["tracks"]
            .as_array()
            .into_iter()
            .flatten()
        {
            let clips = track["audioClips"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|clip| (clip, false))
                .chain(
                    track["sessionSlots"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|slot| (&slot["audio"], true)),
                );
            for (clip, session) in clips {
                if let Some(path) = streamed_path(clip) {
                    streamed_clips += 1;
                    let warped = warped(clip);
                    if (warped && !ndms_engine::warp_preparation::has_warp_geometry(clip))
                        || streamed_clips > ndms_engine::MAX_STREAMED_CLIPS
                    {
                        return Err(NotaResult::InvalidArg);
                    }
                    if !warped && !clip["loop"].is_null() {
                        use ndms_engine::warp_preparation::{Clip, ClipTempo};
                        let asset = pending
                            .filter(|asset| asset.path == path)
                            .or_else(|| self.sample_by_path(&path))
                            .ok_or(NotaResult::InvalidArg)?;
                        let SampleStorage::Disk(source, _) = &asset.storage else {
                            return Err(NotaResult::InvalidArg);
                        };
                        let tempo = TempoMap::from_manifest(document.manifest())
                            .map_err(|_| NotaResult::InvalidArg)?;
                        let clock =
                            ClipTempo::prepare(&tempo).map_err(|_| NotaResult::InvalidArg)?;
                        let slot_clip = session.then(|| {
                            let mut metadata = clip.clone();
                            metadata["startBeat"] = json!(0.0);
                            metadata
                        });
                        Clip::validate_streamed_loop(
                            slot_clip.as_ref().unwrap_or(clip),
                            Arc::clone(source),
                            self.rate,
                            &clock,
                            clip["active"].as_bool().unwrap_or(true),
                        )
                        .map_err(|_| NotaResult::InvalidArg)?;
                    }
                    overrides.insert(path, StreamingPolicy::Disk);
                }
            }
        }
        Ok(overrides)
    }

    pub(crate) fn graph_streaming_stats(&self) -> ndms_engine::StreamingStats {
        if self.runtime.running() {
            self.runtime.streaming_stats().unwrap_or_default()
        } else {
            self.renderer
                .as_ref()
                .map(Renderer::streaming_stats)
                .unwrap_or_default()
        }
    }

    pub(crate) fn allocate_take_id(&mut self) -> Result<i32, NotaResult> {
        let id = self.next_take_id;
        self.next_take_id = id.checked_add(1).ok_or(NotaResult::Unknown)?;
        Ok(id)
    }

    pub(crate) fn edit_new_modulator(
        &mut self,
        track: i32,
        edit: impl FnOnce(&mut Value, i32) -> Result<(), NotaResult>,
    ) -> Result<i32, NotaResult> {
        let row = if track == MASTER_TRACK_ID {
            &self.document.manifest()["master"]
        } else {
            &self.document.manifest()["tracks"]
                [self.track_index(track).ok_or(NotaResult::InvalidArg)?]
        };
        let last = row["modulators"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|modulator| {
                modulator["id"]
                    .as_i64()
                    .and_then(|id| i32::try_from(id).ok())
            })
            .max()
            .unwrap_or(0);
        let id = self
            .next_modulator_ids
            .get(&track)
            .copied()
            .unwrap_or(1)
            .max(last.checked_add(1).ok_or(NotaResult::Unknown)?);
        let next = id.checked_add(1).ok_or(NotaResult::Unknown)?;
        let mut manifest = self.document.manifest().clone();
        edit(&mut manifest, id)?;
        let document = self
            .document
            .with_manifest(manifest)
            .map_err(|_| NotaResult::InvalidArg)?;
        let ids = self.ordered_track_ids();
        self.commit_authoring_edit(
            true,
            document,
            &ids,
            Arc::clone(&self.cv_identities),
            Some(PendingEdit::ModulatorAdded),
            None,
        )?;
        Arc::make_mut(&mut self.next_modulator_ids).insert(track, next);
        Ok(id)
    }

    pub(crate) fn revision(&self) -> u64 {
        self.revision
    }

    pub(crate) fn cv_route_id(&self, track: i32, index: usize) -> Option<u64> {
        self.cv_identities.get(track, index)
    }

    /// Edit a cable of `document`, a version of the current one with other values.
    pub(crate) fn edit_cv_route_preserving_id<T>(
        &mut self,
        document: ProjectDocument,
        owner: i32,
        index: usize,
        edit: impl FnOnce(&mut Value) -> Result<T, NotaResult>,
    ) -> Result<T, NotaResult> {
        self.cv_route_id(owner, index)
            .ok_or(NotaResult::InvalidArg)?;
        let track = if owner == MASTER_TRACK_ID {
            None
        } else {
            Some(self.track_index(owner).ok_or(NotaResult::InvalidArg)?)
        };
        let mut manifest = document.manifest().clone();
        let result = edit(&mut manifest)?;
        if manifest == *self.document.manifest() {
            return Ok(result);
        }
        let owner_row = track.map_or(&manifest["master"], |track| &manifest["tracks"][track]);
        let route = &owner_row["cvLinks"][index];
        if !route.is_object() {
            return Err(NotaResult::InvalidArg);
        }
        let ids = self.tracks.iter().map(|track| track.id).collect::<Vec<_>>();
        let mut rebound = Arc::clone(&self.cv_identities);
        Arc::make_mut(&mut rebound).rebind(owner, index, route, &ids)?;
        let document = document
            .with_manifest(manifest)
            .map_err(|_| NotaResult::InvalidArg)?;
        self.commit_authoring_edit(true, document, &ids, rebound, None, None)?;
        Ok(result)
    }

    pub(crate) fn track_count(&self) -> i32 {
        self.tracks.len() as i32
    }

    pub(crate) fn track_info(&self, index: usize) -> Option<NotaTrackInfo> {
        let id = self.track_id(index)?;
        let fields = &self.document.manifest()["tracks"][index];
        let controls = self
            .renderer
            .as_ref()
            .and_then(|renderer| renderer.track_controls(index));
        Some(NotaTrackInfo {
            id,
            r#type: fields["type"].as_i64().unwrap_or(0) as i32,
            clip_count: ["audioClips", "midiClips"]
                .into_iter()
                .map(|field| fields[field].as_array().map_or(0, Vec::len) as i32)
                .sum(),
            muted: i32::from(fields["mute"].as_bool().unwrap_or(false)),
            soloed: i32::from(fields["solo"].as_bool().unwrap_or(false)),
            armed: i32::from(fields["armed"].as_bool().unwrap_or(false)),
            volume: controls.map_or_else(
                || fields["volume"].as_f64().unwrap_or(1.0) as f32,
                |[_, volume]| volume,
            ),
            pan: controls.map_or_else(
                || fields["pan"].as_f64().unwrap_or(0.0) as f32,
                |[pan, _]| pan,
            ),
            group_id: fields["groupId"]
                .as_u64()
                .and_then(|index| usize::try_from(index).ok())
                .and_then(|index| self.track_id(index))
                .unwrap_or(-1),
        })
    }

    pub(crate) fn clip_info(&self, id: i32, clip: i32) -> Option<NotaClipInfo> {
        crate::clips::snapshot_info(self, id, clip)
    }

    pub(crate) fn track_name(&self, id: i32) -> &str {
        self.track_index(id)
            .and_then(|index| self.document.manifest()["tracks"][index]["name"].as_str())
            .unwrap_or("")
    }

    pub(crate) fn set_mute_before_solo(&mut self, id: i32, muted: bool) -> Result<(), NotaResult> {
        let index = self.track_index(id).ok_or(NotaResult::InvalidArg)?;
        self.tracks[index].mute_before_solo = muted;
        Ok(())
    }

    pub(crate) fn mute_before_solo(&self, id: i32) -> bool {
        self.track_index(id)
            .is_some_and(|index| self.tracks[index].mute_before_solo)
    }

    pub(crate) fn set_track_field(
        &mut self,
        id: i32,
        field: &str,
        value: Value,
    ) -> Result<(), NotaResult> {
        let index = self.track_index(id).ok_or(NotaResult::InvalidArg)?;
        let edit = |manifest: &mut Value| {
            manifest["tracks"][index][field] = value;
            Ok(())
        };
        if field == "armed" {
            // Arming changes live input ownership, not offline synthesis or its active voices.
            let renderer = self.renderer.take();
            let result = self.edit_live_manifest(edit);
            self.renderer = renderer;
            result
        } else if matches!(field, "volume" | "pan" | "mute" | "solo" | "sends" | "cue") {
            self.edit_live_manifest(edit)
        } else {
            self.edit_manifest(edit)
        }
    }

    pub(crate) fn track_index(&self, id: i32) -> Option<usize> {
        self.tracks.iter().position(|track| track.id == id)
    }

    pub(crate) fn rendered_keys(&self, id: i32) -> Option<u128> {
        let renderer = self.renderer.as_ref()?;
        let track = self.track_index(id)?;
        Some(renderer.controller_receipts()?.pressed_pitches(track))
    }

    pub(crate) fn rhythm_revision(&self, index: usize) -> u32 {
        self.tracks[index].rhythm_revision
    }

    pub(crate) fn mark_rhythm_edit(&mut self, index: usize) {
        let revision = &mut self.tracks[index].rhythm_revision;
        *revision = revision.wrapping_add(1) & 0x00ff_ffff;
    }

    pub(crate) fn orphaned_midi_sources(&self, track: i32) -> &[(usize, i32)] {
        self.track_index(track)
            .map_or(&[], |index| &self.tracks[index].orphaned_midi_sources)
    }

    pub(crate) fn clear_orphaned_midi_sources(&mut self, track: i32) {
        if let Some(index) = self.track_index(track) {
            self.tracks[index].orphaned_midi_sources.clear();
        }
    }

    pub(crate) fn ordered_track_ids(&self) -> Vec<i32> {
        self.tracks.iter().map(|track| track.id).collect()
    }

    pub(crate) fn track_id(&self, index: usize) -> Option<i32> {
        self.tracks.get(index).map(|track| track.id)
    }

    pub(crate) fn document(&self) -> &ProjectDocument {
        &self.document
    }

    pub(crate) fn playback_document(&self) -> Result<ProjectDocument, NotaResult> {
        let ids = self.ordered_track_ids();
        let mut document = self.project_recording_view(&self.document, &ids)?;
        self.rack_grains
            .project(&mut document, &self.routing_identities, &ids);
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        if let Some(projected) =
            self.hosted
                .bypass_unavailable(&document, &self.routing_identities, &ids)?
        {
            return Ok(projected);
        }
        Ok(document)
    }

    fn project_recording_view(
        &self,
        document: &ProjectDocument,
        ids: &[i32],
    ) -> Result<ProjectDocument, NotaResult> {
        let document =
            crate::recording::playback_without_linear_preview(&self.recording, document, ids)?
                .unwrap_or_else(|| document.clone());
        Ok(self
            .automation_write
            .projected(&document, ids)?
            .unwrap_or(document))
    }

    pub(crate) fn refresh_automation_view(&mut self, keep_sound: bool) -> Result<(), NotaResult> {
        self.refresh_automation_view_at_clock(keep_sound, false)
    }

    pub(crate) fn refresh_automation_view_at_clock(
        &mut self,
        keep_sound: bool,
        keep_sample: bool,
    ) -> Result<(), NotaResult> {
        if keep_sound && self.gate_renderer.is_some() {
            self.ensure_renderer()?;
        }
        let document = self.playback_document()?;
        let tempo_change = self.playback_tempo_change(&document)?;
        let overrides = self.streaming_overrides(&document, None)?;
        let activity = self
            .runtime
            .has_output()
            .then(|| self.routing_activity_plan());
        let track_ids = self.ordered_track_ids();
        let (runtime, graph) = self.graph_sources(&document, &overrides, &track_ids);
        runtime.publish_graph(
            graph,
            activity,
            if tempo_change.is_some() {
                GraphClock::Beat
            } else {
                GraphClock::Frame
            },
        )?;
        let tempo_change = tempo_change.map(|(map, position)| {
            if keep_sample {
                (map, self.position)
            } else {
                (map, position)
            }
        });
        self.apply_playback_tempo(tempo_change);
        let previous = if keep_sound {
            self.renderer.take()
        } else {
            None
        };
        self.invalidate_renderer();
        if let Some(previous) = previous {
            self.gate_renderer = Some(RendererHandoff::Sound(previous, SoundEdit::Clips));
        }
        self.meters.clear();
        Ok(())
    }

    pub(crate) fn edit_automation_samples(
        &mut self,
        edit: impl FnOnce(&mut Value) -> Result<(), NotaResult>,
    ) -> Result<(), NotaResult> {
        let mut manifest = self.document.manifest().clone();
        edit(&mut manifest)?;
        if manifest == *self.document.manifest() {
            return Ok(());
        }
        if crate::transport::tempo::tempo_points(&manifest)
            != crate::transport::tempo::tempo_points(self.document.manifest())
        {
            TempoMap::from_manifest(&manifest).map_err(|_| NotaResult::InvalidArg)?;
        }
        let document = self
            .document
            .with_manifest(manifest)
            .map_err(|_| NotaResult::InvalidArg)?;
        let ids = self.tracks.iter().map(|track| track.id).collect::<Vec<_>>();
        let before = self.automation_write.projected(&self.document, &ids)?;
        let after = self.automation_write.projected(&document, &ids)?;
        if before.as_ref().unwrap_or(&self.document).manifest()
            != after.as_ref().unwrap_or(&document).manifest()
        {
            return self.commit_document(document);
        }
        self.revision = self.revision.checked_add(1).ok_or(NotaResult::Unknown)?;
        self.document = document;
        Ok(())
    }

    pub(crate) fn checkpoint_automation_write(
        &mut self,
        owner: i32,
        record: bool,
    ) -> Result<(), NotaResult> {
        let track = if owner == MASTER_TRACK_ID {
            None
        } else {
            Some(self.track_index(owner).ok_or(NotaResult::InvalidArg)?)
        };
        let revision = self.revision.checked_add(1).ok_or(NotaResult::Unknown)?;
        let previous = record.then(|| self.checkpoint()).flatten();
        if let Some(track) = track {
            self.tracks[track].structural_revision = revision;
        }
        self.revision = revision;
        self.record(previous);
        Ok(())
    }

    pub(crate) fn edit_manifest<T>(
        &mut self,
        edit: impl FnOnce(&mut Value) -> Result<T, NotaResult>,
    ) -> Result<T, NotaResult> {
        self.update_manifest(true, edit)
    }

    pub(crate) fn edit_live_manifest<T>(
        &mut self,
        edit: impl FnOnce(&mut Value) -> Result<T, NotaResult>,
    ) -> Result<T, NotaResult> {
        self.update_manifest(false, edit)
    }

    pub(crate) fn edit_recording_midi_preview<T>(
        &mut self,
        audible: bool,
        edit: impl FnOnce(&mut Value) -> Result<T, NotaResult>,
    ) -> Result<T, NotaResult> {
        if audible {
            self.recording.applying_midi_preview = true;
            let result = self.edit_live_manifest(edit);
            self.recording.applying_midi_preview = false;
            return result;
        }
        // The recorded notes already sounded through monitoring in a linear take.
        let mut manifest = self.document.manifest().clone();
        let result = edit(&mut manifest)?;
        let document = self
            .document
            .with_manifest(manifest)
            .map_err(|_| NotaResult::InvalidArg)?;
        self.revision = self.revision.checked_add(1).ok_or(NotaResult::Unknown)?;
        self.document = document;
        Ok(result)
    }

    /// Replace the document by one that the running graph already plays.
    pub(crate) fn keep_document(&mut self, document: ProjectDocument) -> Result<(), NotaResult> {
        self.revision = self.revision.checked_add(1).ok_or(NotaResult::Unknown)?;
        self.document = document;
        Ok(())
    }

    pub(crate) fn update_manifest<T>(
        &mut self,
        checkpoint: bool,
        edit: impl FnOnce(&mut Value) -> Result<T, NotaResult>,
    ) -> Result<T, NotaResult> {
        self.update_manifest_with_timing(checkpoint, None, edit)
    }

    pub(crate) fn update_manifest_with_timing<T>(
        &mut self,
        checkpoint: bool,
        timing: Option<FreezeTimings>,
        edit: impl FnOnce(&mut Value) -> Result<T, NotaResult>,
    ) -> Result<T, NotaResult> {
        self.update_manifest_with_pending(checkpoint, timing.map(PendingEdit::FrozenTiming), edit)
    }

    pub(crate) fn commit_tempo_write(
        &mut self,
        edit: impl FnOnce(&mut Value) -> Result<(), NotaResult>,
    ) -> Result<(), NotaResult> {
        let pending = (!self.runtime.has_output()).then_some(PendingEdit::SoftwareTempoWrite);
        self.update_manifest_with_pending(true, pending, edit)
    }

    fn update_manifest_with_pending<T>(
        &mut self,
        checkpoint: bool,
        pending: Option<PendingEdit<'_>>,
        edit: impl FnOnce(&mut Value) -> Result<T, NotaResult>,
    ) -> Result<T, NotaResult> {
        let mut manifest = self.document().manifest().clone();
        let value = edit(&mut manifest)?;
        if manifest != *self.document().manifest() {
            let document = self
                .document
                .with_manifest(manifest)
                .map_err(|_| NotaResult::InvalidArg)?;
            self.commit_authoring_edit(
                checkpoint,
                document,
                &self.ordered_track_ids(),
                Arc::clone(&self.cv_identities),
                pending,
                None,
            )?;
        }
        Ok(value)
    }

    pub(crate) fn edit_document<T>(
        &mut self,
        checkpoint: bool,
        edit: impl FnOnce(&ProjectDocument) -> Result<(ProjectDocument, T), NotaResult>,
    ) -> Result<T, NotaResult> {
        let (document, result) = edit(&self.document)?;
        let ids = self.tracks.iter().map(|track| track.id).collect::<Vec<_>>();
        self.commit_authoring_edit(
            checkpoint,
            document,
            &ids,
            Arc::clone(&self.cv_identities),
            None,
            None,
        )?;
        Ok(result)
    }

    pub(crate) fn edit_instrument_parameter(
        &mut self,
        document: ProjectDocument,
        edit: InstrumentParameterEdit,
    ) -> Result<(), NotaResult> {
        let ids = self.tracks.iter().map(|track| track.id).collect::<Vec<_>>();
        self.commit_document_layout(
            document,
            &ids,
            Arc::clone(&self.cv_identities),
            Arc::clone(&self.routing_identities),
            Arc::clone(&self.rack_grains),
            Some(PendingEdit::InstrumentParameter(edit)),
        )
    }

    pub(crate) fn edit_instrument_replacement(
        &mut self,
        track: i32,
        edit: impl FnOnce(&ProjectDocument) -> Result<ProjectDocument, NotaResult>,
    ) -> Result<(), NotaResult> {
        let document = edit(&self.document)?;
        let ids = self.tracks.iter().map(|track| track.id).collect::<Vec<_>>();
        let mut routing = Arc::clone(&self.routing_identities);
        Arc::make_mut(&mut routing).replace_instrument(track, None);
        // CV links keep their indexed addresses across a new instrument identity.
        self.commit_authoring_edit(
            true,
            document,
            &ids,
            Arc::clone(&self.cv_identities),
            None,
            Some(routing),
        )
    }

    // Commit routing before history and hosted devices observe the new slot order.
    pub(crate) fn edit_manifest_with_routing<T>(
        &mut self,
        edit: impl FnOnce(&mut Value) -> Result<T, NotaResult>,
        adjust: impl FnOnce(&mut RoutingIdentities, &T),
    ) -> Result<T, NotaResult> {
        self.edit_document_with_routing(
            |document| {
                let mut manifest = document.manifest().clone();
                let result = edit(&mut manifest)?;
                let next = document
                    .with_manifest(manifest)
                    .map_err(|_| NotaResult::InvalidArg)?;
                Ok((next, result))
            },
            adjust,
        )
    }

    pub(crate) fn edit_document_with_routing<T>(
        &mut self,
        edit: impl FnOnce(&ProjectDocument) -> Result<(ProjectDocument, T), NotaResult>,
        adjust: impl FnOnce(&mut RoutingIdentities, &T),
    ) -> Result<T, NotaResult> {
        let (document, result) = edit(&self.document)?;
        let ids = self.tracks.iter().map(|track| track.id).collect::<Vec<_>>();
        let mut routing = Arc::clone(&self.routing_identities);
        adjust(Arc::make_mut(&mut routing), &result);
        let cv = if self.cv_identities.is_empty() {
            Arc::clone(&self.cv_identities)
        } else {
            Arc::new(self.cv_identities.rebind_moved(
                self.document.manifest(),
                document.manifest(),
                &ids,
                &self.routing_identities,
                &routing,
            ))
        };
        self.commit_authoring_edit(true, document, &ids, cv, None, Some(routing))?;
        Ok(result)
    }

    pub(crate) fn set_rack_grain_sample(
        &mut self,
        track: i32,
        host: i32,
        chain: i32,
        path: &Path,
        root: i32,
    ) -> Result<(), NotaResult> {
        let track_index = self.track_index(track).ok_or(NotaResult::InvalidArg)?;
        let mut routing = Arc::clone(&self.routing_identities);
        let leaf = Arc::make_mut(&mut routing)
            .renew_grain_leaf(track, host, chain)
            .ok_or(NotaResult::InvalidArg)?;
        let path = fs::canonicalize(path).map_err(|_| NotaResult::InvalidArg)?;
        let (storage, channels) = self.sample_loading.read(&path, true)?;
        let id = allocate_sample_id()?;
        let mut grains = Arc::clone(&self.rack_grains);
        Arc::make_mut(&mut grains).replace(
            leaf,
            SampleAsset {
                id,
                path,
                storage,
                channels,
            },
            root,
        )?;
        let previous = self.checkpoint();
        let ids = self.tracks.iter().map(|track| track.id).collect::<Vec<_>>();
        self.commit_document_layout(
            self.document.clone(),
            &ids,
            Arc::clone(&self.cv_identities),
            routing,
            grains,
            None,
        )?;
        self.tracks[track_index].structural_revision = self.revision;
        self.record(previous);
        Ok(())
    }

    fn commit_authoring_edit(
        &mut self,
        checkpoint: bool,
        document: ProjectDocument,
        ids: &[i32],
        previous_cv: Arc<CvIdentities>,
        pending: Option<PendingEdit<'_>>,
        routing: Option<Arc<RoutingIdentities>>,
    ) -> Result<(), NotaResult> {
        let new = &document.manifest()["tracks"];
        if new.as_array().map(Vec::len) != Some(self.tracks.len()) {
            return Err(NotaResult::InvalidArg);
        }
        let changed = if checkpoint {
            let old = &self.document.manifest()["tracks"];
            (0..self.tracks.len())
                .filter(|&index| {
                    if old[index] != new[index] {
                        return true;
                    }
                    // Identical rows can still represent a new instrument or reordered inserts.
                    routing.as_ref().is_some_and(|next| {
                        let track = ids[index];
                        self.routing_identities.query(track, -1, -1, 0, -1)
                            != next.query(track, -1, -1, 0, -1)
                            || old[index]["devices"].as_array().is_some_and(|rows| {
                                (0..rows.len() as i32).any(|slot| {
                                    self.routing_identities.query(track, -1, -1, 1, slot)
                                        != next.query(track, -1, -1, 1, slot)
                                })
                            })
                    })
                })
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        let previous = checkpoint.then(|| self.checkpoint()).flatten();
        self.commit_document_layout(
            document,
            ids,
            previous_cv,
            routing.unwrap_or_else(|| Arc::clone(&self.routing_identities)),
            Arc::clone(&self.rack_grains),
            pending,
        )?;
        if checkpoint {
            for index in changed {
                self.tracks[index].structural_revision = self.revision;
            }
        }
        self.record(previous);
        Ok(())
    }

    pub(crate) fn edit_send_connections(
        &mut self,
        before: SendChanges,
        edit: impl FnOnce(&mut Value) -> Result<(), NotaResult>,
    ) -> Result<(), NotaResult> {
        if before.is_empty() {
            return Ok(());
        }
        let checkpoint = self.checkpoint().map(|mut snapshot| {
            snapshot.sends = before;
            snapshot
        });
        self.edit_live_manifest(edit)?;
        self.record(checkpoint);
        Ok(())
    }

    pub(crate) fn orphaned_main_output(&self, index: usize) -> Option<i32> {
        self.tracks.get(index)?.orphaned_main_output
    }

    pub(crate) fn edit_main_output(
        &mut self,
        index: usize,
        encoded: Option<i64>,
    ) -> Result<(), NotaResult> {
        let current = self.document.manifest()["tracks"][index]["mainOutput"].as_i64();
        let orphan = self.orphaned_main_output(index);
        if orphan.is_none() && current == encoded {
            return Ok(());
        }
        let mut manifest = self.document.manifest().clone();
        let row = manifest["tracks"][index]
            .as_object_mut()
            .ok_or(NotaResult::InvalidArg)?;
        if let Some(encoded) = encoded {
            row.insert("mainOutput".into(), json!(encoded));
        } else {
            row.remove("mainOutput");
        }
        crate::tracks::validate_main_routes(&manifest)?;
        if current == encoded {
            self.checkpoint_track(self.tracks[index].id)?;
        } else {
            self.edit_manifest(|value| {
                *value = manifest;
                Ok(())
            })?;
        }
        self.tracks[index].orphaned_main_output = None;
        Ok(())
    }

    pub(crate) fn edit_tracks<T>(
        &mut self,
        checkpoint: bool,
        edit: impl FnOnce(
            &ProjectDocument,
            &mut Vec<Option<i32>>,
        ) -> Result<(ProjectDocument, T), NotaResult>,
    ) -> Result<(T, Vec<i32>), NotaResult> {
        let mut order = self
            .tracks
            .iter()
            .map(|track| Some(track.id))
            .collect::<Vec<_>>();
        let (document, result) = edit(&self.document, &mut order)?;
        let rows = document.manifest()["tracks"]
            .as_array()
            .ok_or(NotaResult::InvalidArg)?;
        if rows.len() != order.len() {
            return Err(NotaResult::InvalidArg);
        }
        let revision = self.revision.checked_add(1).ok_or(NotaResult::Unknown)?;
        let mut next = self.next_track_id;
        let mut used = HashSet::with_capacity(order.len());
        let retained = order.iter().flatten().copied().collect::<HashSet<_>>();
        let mut tracks = Vec::with_capacity(order.len());
        for (row, id) in rows.iter().zip(order) {
            if let Some(id) = id {
                if !used.insert(id) {
                    return Err(NotaResult::InvalidArg);
                }
                let index = self.track_index(id).ok_or(NotaResult::InvalidArg)?;
                let mut track = self.tracks[index].clone();
                let old = &self.document.manifest()["tracks"][index];
                if row["mainOutput"].as_i64() == Some(-1)
                    && let Some(dest) = old["mainOutput"]
                        .as_u64()
                        .and_then(|v| usize::try_from(v).ok())
                    && let Some(dest_id) = self.track_id(dest)
                    && !retained.contains(&dest_id)
                {
                    track.orphaned_main_output = Some(dest_id);
                }
                if retained.len() < self.tracks.len() {
                    let mut slot = 0;
                    let mut previous = track.orphaned_midi_sources.iter().peekable();
                    let mut removed = Vec::new();
                    for source in crate::track_io::midi_source_indices(old) {
                        while previous
                            .peek()
                            .is_some_and(|(position, _)| *position == slot)
                        {
                            previous.next();
                            slot += 1;
                        }
                        if let Some(source) = self.track_id(source)
                            && !retained.contains(&source)
                        {
                            removed.push((slot, source));
                        }
                        slot += 1;
                    }
                    track.orphaned_midi_sources.extend(removed);
                    track.orphaned_midi_sources.sort_unstable();
                }
                if checkpoint && row != old {
                    track.structural_revision = revision;
                }
                tracks.push(track);
            } else {
                let id = next;
                next = next.checked_add(1).ok_or(NotaResult::Unknown)?;
                if next == MASTER_TRACK_ID {
                    next += 1;
                }
                tracks.push(Track {
                    id,
                    structural_revision: revision,
                    ..Track::default()
                });
            }
        }
        let ids = tracks.iter().map(|track| track.id).collect::<Vec<_>>();
        let previous = checkpoint.then(|| self.checkpoint()).flatten();
        self.commit_document_layout(
            document,
            &ids,
            Arc::clone(&self.cv_identities),
            Arc::clone(&self.routing_identities),
            Arc::clone(&self.rack_grains),
            None,
        )?;
        self.next_track_id = next;
        self.tracks = tracks;
        self.record(previous);
        Ok((result, ids))
    }

    pub(crate) fn invalidate_renderer(&mut self) {
        self.renderer = None;
        self.imported_graph = None;
        self.continued_scope_history = None;
        self.gate_renderer = None;
        self.insert_continuation = None;
    }

    pub(crate) fn edit_inserting_scene<T>(
        &mut self,
        at: usize,
        edit: impl FnOnce(&mut Self) -> Result<T, NotaResult>,
    ) -> Result<T, NotaResult> {
        if self.gate_renderer.is_some() {
            self.ensure_renderer()?;
        }
        let previous = self.renderer.take();
        let result = edit(self);
        if let Some(previous) = previous {
            if result.is_ok() {
                self.gate_renderer = Some(RendererHandoff::SceneInserted(previous, at));
            } else {
                self.renderer = Some(previous);
            }
        }
        result
    }

    pub(crate) fn edit_retaining_insert<T>(
        &mut self,
        id: EffectId,
        continuation: ndms_engine::InsertContinuation,
        edit: impl FnOnce(&mut Self) -> Result<T, NotaResult>,
    ) -> Result<T, NotaResult> {
        if self.runtime.has_output() {
            return edit(self);
        }
        if self.insert_continuation.is_some() {
            let _ = self.ensure_renderer();
        }
        let Some(previous) = self.renderer.take() else {
            return edit(self);
        };
        let revision = self.revision;
        let result = edit(self);
        if result.is_err() || revision == self.revision {
            self.renderer = Some(previous);
        } else {
            self.insert_continuation = Some((previous, id, continuation));
        }
        result
    }

    pub(crate) fn checkpoint_recording_commit(
        &mut self,
        attempt: Option<&crate::recording::retry::Attempt>,
        commit: impl FnOnce(&mut Self) -> Result<(), NotaResult>,
    ) -> Result<(), NotaResult> {
        let (Some(mut before), Some(attempt)) = (self.checkpoint(), attempt) else {
            return commit(self);
        };
        let ids = before
            .tracks
            .iter()
            .map(|track| track.id)
            .collect::<Vec<_>>();
        let mut manifest = before.document.manifest().clone();
        attempt.restore_automation(&mut manifest, &ids, &before.routing_identities);
        if manifest == *before.document.manifest() {
            return commit(self);
        }
        let changed_tracks = ids
            .iter()
            .copied()
            .enumerate()
            .filter(|(index, _)| {
                manifest["tracks"][*index] != before.document.manifest()["tracks"][*index]
            })
            .map(|(_, id)| id)
            .collect::<Vec<_>>();
        let checkpoint_revision = self.revision.checked_add(1).ok_or(NotaResult::Unknown)?;
        before.document = before
            .document
            .with_manifest(manifest)
            .map_err(|_| NotaResult::InvalidArg)?;
        self.history.suspend();
        let result = commit(self);
        self.history.resume();
        if result.is_ok() {
            self.revision = self.revision.max(checkpoint_revision);
            for id in changed_tracks {
                if let Some(index) = self.track_index(id) {
                    self.tracks[index].structural_revision = self.revision;
                }
            }
            self.record(Some(before));
        }
        result
    }

    pub(crate) fn restore_recording_attempt(
        &mut self,
        boundary: usize,
        attempt: &crate::recording::retry::Attempt,
    ) -> Result<(), NotaResult> {
        let replacement = self.history.map_undo_since(boundary, |snapshot| {
            let mut restored = snapshot.clone();
            if snapshot.structural {
                let mut manifest = snapshot.document.manifest().clone();
                let ids = snapshot
                    .tracks
                    .iter()
                    .map(|track| track.id)
                    .collect::<Vec<_>>();
                attempt.restore(&mut manifest, &ids, &snapshot.routing_identities);
                restored.document = snapshot
                    .document
                    .with_manifest(manifest)
                    .map_err(|_| NotaResult::InvalidArg)?;
            }
            Ok::<_, NotaResult>(restored)
        })?;
        let ids = self.tracks.iter().map(|track| track.id).collect::<Vec<_>>();
        let routes = Arc::clone(&self.routing_identities);
        self.edit_live_manifest(|manifest| {
            attempt.restore(manifest, &ids, &routes);
            Ok(())
        })?;
        self.history.replace_undo_since(boundary, replacement);
        Ok(())
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot {
            document: self.document.clone(),
            tracks: self.tracks.clone(),
            structural: true,
            mix: MixValues::new(),
            sends: SendChanges::new(),
            cv_identities: self.cv_identities.clone(),
            next_modulator_ids: Arc::clone(&self.next_modulator_ids),
            routing_identities: Arc::clone(&self.routing_identities),
            rack_grains: Arc::clone(&self.rack_grains),
            rack_checkpoint: None,
            authored_effect_states: HashSet::new(),
            freeze_timings: self.freeze.timing_snapshot(),
        }
    }

    pub(crate) fn begin_mix(&mut self, keys: impl Iterator<Item = MixKey>) -> Option<i32> {
        let before = keys
            .filter_map(|key| self.mix_value(key).map(|value| (key, value)))
            .collect::<MixValues>();
        if before.is_empty() {
            return None;
        }
        let id = self.next_mix_gesture;
        self.next_mix_gesture = id.checked_add(1)?;
        self.mix_gestures.insert(
            id,
            (
                self.history.edit_count(),
                self.history.undo_boundary(),
                before,
            ),
        );
        Some(id)
    }

    pub(crate) fn end_mix(&mut self, id: i32) {
        let Some((edit_count, boundary, mut before)) = self.mix_gestures.remove(&id) else {
            return;
        };
        before.retain(|&key, value| self.mix_value(key).is_some_and(|current| current != *value));
        if before.is_empty() {
            return;
        }
        let mut snapshot = self.snapshot();
        snapshot.structural = false;
        snapshot.mix = before;
        let start = (edit_count != self.history.edit_count()).then_some(boundary);
        self.history
            .record_mix(snapshot, Self::merge_history, start);
    }

    pub(crate) fn mix_value(&self, key: MixKey) -> Option<MixValue> {
        key.read(&self.document, &self.routing_identities, |id| {
            self.track_index(id)
        })
    }

    pub(crate) fn has_mix_target(&self, key: MixKey) -> bool {
        self.mix_gestures
            .values()
            .any(|(_, _, targets)| targets.contains_key(&key))
    }

    fn inverse_snapshot(&self, target: &Snapshot) -> Snapshot {
        let mut inverse = self.snapshot();
        inverse.structural = target.structural;
        inverse.authored_effect_states = target.authored_effect_states.clone();
        inverse.mix = target
            .mix
            .keys()
            .filter_map(|&key| self.mix_value(key).map(|value| (key, value)))
            .collect();
        if !target.sends.is_empty() {
            let ids = self.tracks.iter().map(|track| track.id).collect::<Vec<_>>();
            inverse.sends = send_history::inverse(&target.sends, self.document.manifest(), &ids);
        }
        inverse
    }

    fn checkpoint(&self) -> Option<Snapshot> {
        self.history.is_recording().then(|| self.snapshot())
    }

    pub(crate) fn checkpoint_track(&mut self, id: i32) -> Result<(), NotaResult> {
        let index = self.track_index(id).ok_or(NotaResult::InvalidArg)?;
        let revision = self.revision.checked_add(1).ok_or(NotaResult::Unknown)?;
        let previous = self.checkpoint();
        self.revision = revision;
        self.tracks[index].structural_revision = revision;
        self.record(previous);
        Ok(())
    }

    pub(crate) fn record_previous_document(
        &mut self,
        id: i32,
        previous: ProjectDocument,
    ) -> Result<(), NotaResult> {
        let index = self.track_index(id).ok_or(NotaResult::InvalidArg)?;
        if previous.manifest()["tracks"].as_array().map(Vec::len) != Some(self.tracks.len()) {
            return Err(NotaResult::InvalidArg);
        }
        let Some(mut snapshot) = self.checkpoint() else {
            return Ok(());
        };
        let revision = self.revision.checked_add(1).ok_or(NotaResult::Unknown)?;
        snapshot.document = previous;
        self.revision = revision;
        self.tracks[index].structural_revision = revision;
        self.record(Some(snapshot));
        Ok(())
    }

    fn merge_history(first: &mut Snapshot, mut next: Snapshot) {
        crate::gestures::retain_new_rhythm_receivers(&first.mix, &mut next.mix);
        if first.structural && next.rack_checkpoint.is_some() {
            first.rack_checkpoint = next.rack_checkpoint.take();
        }
        if !first.structural && next.structural {
            std::mem::swap(first, &mut next);
            for (key, value) in next.mix {
                first.mix.insert(key, value);
            }
            send_history::merge(&mut next.sends, std::mem::take(&mut first.sends));
            first.sends = next.sends;
        } else {
            for (key, value) in next.mix {
                first.mix.entry(key).or_insert(value);
            }
            send_history::merge(&mut first.sends, next.sends);
        }
        first
            .authored_effect_states
            .extend(next.authored_effect_states);
    }

    fn retain_rack_checkpoint(&self, snapshot: &mut Snapshot) {
        if !snapshot.structural {
            return;
        }
        let track_changed = snapshot.tracks.iter().enumerate().any(|(i, track)| {
            let Some(j) = self.track_index(track.id) else {
                return false;
            };
            let before = &snapshot.document.manifest()["tracks"][i]["instrument"];
            let after = &self.document.manifest()["tracks"][j]["instrument"];
            matches!(before["kind"].as_i64(), Some(3 | 4)) && before["state"] != after["state"]
        });
        if track_changed {
            snapshot.rack_checkpoint = Some(Arc::new(RackCheckpoint {
                document: self.document.clone(),
                tracks: self.tracks.clone(),
                routing: Arc::clone(&self.routing_identities),
            }));
        }
    }

    fn direct_effect_rows(&self) -> HashMap<u64, &Value> {
        direct_effects(&self.document, &self.tracks, &self.routing_identities)
            .map(|(id, _, _, row)| (id, row))
            .collect()
    }

    fn preserve_direct_effect_states(&self, snapshot: &mut Snapshot, manifest: &mut Value) {
        let live = self.direct_effect_rows();
        let mut inherited_states = Vec::new();
        for (id, owner, slot, before) in direct_effects(
            &snapshot.document,
            &snapshot.tracks,
            &snapshot.routing_identities,
        ) {
            let Some(now) = live.get(&id) else { continue };
            if snapshot.authored_effect_states.contains(&id) || !same_direct_effect(before, now) {
                continue;
            }
            if before.get("state") == now.get("state") {
                continue;
            }
            let device = match owner {
                NodeId::Master => &mut manifest["master"]["devices"][slot],
                NodeId::Track(index) => {
                    let track = &snapshot.tracks[index];
                    if let Some(current) = self.track_index(track.id)
                        && self.tracks[current].structural_revision == track.structural_revision
                    {
                        continue;
                    }
                    &mut manifest["tracks"][index]["devices"][slot]
                }
            };
            let fields = device.as_object_mut().expect("direct effect row");
            if let Some(state) = now.get("state") {
                fields.insert("state".into(), state.clone());
                if let Some(reference) = state.as_str() {
                    inherited_states.push(reference);
                }
            } else {
                fields.remove("state");
            }
        }
        for reference in inherited_states {
            snapshot
                .document
                .inherit_staged_plugin_state(&self.document, reference);
        }
    }

    fn record(&mut self, previous: Option<Snapshot>) {
        if let Some(mut previous) = previous {
            let live = self.direct_effect_rows();
            previous.authored_effect_states.extend(
                direct_effects(
                    &previous.document,
                    &previous.tracks,
                    &previous.routing_identities,
                )
                .filter_map(|(id, _, _, before)| {
                    let now = live.get(&id)?;
                    (same_direct_effect(before, now) && before.get("state") != now.get("state"))
                        .then_some(id)
                }),
            );
            self.retain_rack_checkpoint(&mut previous);
            self.history.record(previous, Self::merge_history);
        }
    }

    fn restore(
        &mut self,
        mut snapshot: Snapshot,
        inverse_sends: &mut SendChanges,
    ) -> Result<(), NotaResult> {
        if !snapshot.structural {
            let ids = self.tracks.iter().map(|track| track.id).collect::<Vec<_>>();
            let routing = Arc::clone(&self.routing_identities);
            return self.edit_document(false, |document| {
                let mut document = document.clone();
                for (key, value) in snapshot.mix {
                    document = key.write(
                        &document,
                        &routing,
                        |id| ids.iter().position(|&candidate| candidate == id),
                        value,
                    )?;
                }
                Ok((document, ()))
            });
        }
        let mut manifest = snapshot.document.manifest().clone();
        self.preserve_direct_effect_states(&mut snapshot, &mut manifest);
        let live = self.document.manifest();
        let before = flat_bpm(&manifest);
        let after = flat_bpm(live);
        let restore_frozen_timing = crate::transport::tempo::tempo_points(&manifest)
            != crate::transport::tempo::tempo_points(live);
        let restore_flat_audio = before != after
            && self.automation_write.held_tempo().is_none()
            && !TempoMap::from_manifest(&manifest)
                .map_err(|_| NotaResult::InvalidArg)?
                .has_tempo_lane();
        let meter = manifest["transport"].get("meterMarkers").cloned();
        manifest["transport"] = live["transport"].clone();
        if let Some(transport) = manifest["transport"].as_object_mut() {
            if let Some(meter) = meter {
                transport.insert("meterMarkers".into(), meter);
            } else {
                transport.remove("meterMarkers");
            }
        }
        for (index, track) in snapshot.tracks.iter_mut().enumerate() {
            if let Some(current) = self.track_index(track.id)
                && track.structural_revision == self.tracks[current].structural_revision
            {
                let row = &live["tracks"][current];
                let preserved = &mut manifest["tracks"][index];
                let mut live_row = row.clone();
                let fields = live_row.as_object_mut().ok_or(NotaResult::InvalidArg)?;
                for field in ["mainOutput", "groupId"] {
                    if let Some(value) = preserved.get(field) {
                        fields.insert(field.into(), value.clone());
                    } else {
                        fields.remove(field);
                    }
                }
                inherit_staged_states(&live_row, &self.document, &mut snapshot.document);
                snapshot
                    .document
                    .inherit_staged_wavetables(&self.document, &live_row["instrument"]);
                *preserved = live_row;
                track.mute_before_solo = self.tracks[current].mute_before_solo;
            } else if restore_flat_audio {
                place_audio_track(&mut manifest["tracks"][index], before, after, false);
            }
        }
        let track_ids = snapshot
            .tracks
            .iter()
            .map(|track| track.id)
            .collect::<Vec<_>>();
        let live_ids = self.tracks.iter().map(|track| track.id).collect::<Vec<_>>();
        send_history::restore(
            &mut manifest,
            snapshot.document.manifest(),
            &track_ids,
            (live, &live_ids),
            &snapshot.sends,
            inverse_sends,
        )?;
        let mut document = snapshot
            .document
            .with_manifest(manifest)
            .map_err(|_| NotaResult::InvalidArg)?;
        use crate::rack::history::Version;
        for (index, track) in snapshot.tracks.iter().enumerate() {
            let Some(current) = self.track_index(track.id) else {
                continue;
            };
            if track.structural_revision == self.tracks[current].structural_revision {
                continue;
            }
            let restored = Version {
                document: &document,
                routing: &snapshot.routing_identities,
                index,
            };
            let checkpoint = if let Some(checkpoint) = &snapshot.rack_checkpoint {
                let Some(index) = checkpoint
                    .tracks
                    .iter()
                    .position(|track_at_edit| track_at_edit.id == track.id)
                else {
                    continue;
                };
                Version {
                    document: &checkpoint.document,
                    routing: &checkpoint.routing,
                    index,
                }
            } else {
                Version {
                    document: &snapshot.document,
                    routing: &snapshot.routing_identities,
                    index,
                }
            };
            let live = Version {
                document: &self.document,
                routing: &self.routing_identities,
                index: current,
            };
            if let Some(updated) =
                crate::rack::history::restore(restored, checkpoint, live, track.id)?
            {
                document = updated;
            }
        }
        for (key, value) in snapshot.mix {
            document = key.write(
                &document,
                &snapshot.routing_identities,
                |id| snapshot.tracks.iter().position(|track| track.id == id),
                value,
            )?;
        }
        self.commit_document_layout(
            document,
            &track_ids,
            snapshot.cv_identities,
            snapshot.routing_identities,
            snapshot.rack_grains,
            // Only the authored Tempo lane owns the retained clock in Undo.
            restore_frozen_timing.then_some(PendingEdit::FrozenTiming(snapshot.freeze_timings)),
        )?;
        self.tracks = snapshot.tracks;
        self.next_modulator_ids = snapshot.next_modulator_ids;
        Ok(())
    }

    pub(crate) fn undo(&mut self) -> Result<(), NotaResult> {
        self.history_step(true)
    }

    pub(crate) fn redo(&mut self) -> Result<(), NotaResult> {
        self.history_step(false)
    }

    fn history_step(&mut self, undo: bool) -> Result<(), NotaResult> {
        if self.automation_write.tempo_touched() {
            return if undo {
                crate::automation::write::cancel_tempo(self)
            } else {
                Err(NotaResult::AlreadyRunning)
            };
        }
        loop {
            let target = if undo {
                self.history.undo_target()
            } else {
                self.history.redo_target()
            }
            .cloned()
            .ok_or(NotaResult::Unknown)?;
            let applies =
                target.structural || target.mix.keys().any(|&key| self.mix_value(key).is_some());
            let inverse = if applies {
                let mut inverse = self.inverse_snapshot(&target);
                self.restore(target, &mut inverse.sends)?;
                self.retain_rack_checkpoint(&mut inverse);
                inverse
            } else {
                target
            };
            if undo {
                self.history.finish_undo(inverse);
            } else {
                self.history.finish_redo(inverse);
            }
            if applies {
                return Ok(());
            }
        }
    }

    pub(crate) fn mix_undo_selftest(&mut self) -> bool {
        let mut probe = Self::new();
        let master = MixKey::MasterVolume;
        let original = probe.mix_value(master).unwrap_or(MixValue::Scalar(1.0));
        let mut live = probe.snapshot();
        live.structural = false;
        live.mix.insert(master, original.clone());
        probe.history.record(live, Self::merge_history);
        let setup = probe.edit_live_manifest(|manifest| {
            manifest["transport"]["masterVolume"] = json!(0.25);
            Ok(())
        });

        let mut dangling = probe.snapshot();
        dangling.structural = false;
        dangling
            .mix
            .insert(MixKey::TrackVolume(i32::MAX), MixValue::Scalar(1.0));
        probe.history.record(dangling, Self::merge_history);

        let passed = setup.is_ok()
            && probe.undo().is_ok()
            && probe.mix_value(master) == Some(original)
            && probe.history.undo_target().is_none()
            && probe.redo().is_ok()
            && probe.mix_value(master) == Some(MixValue::Scalar(0.25))
            && probe.redo().is_err()
            && probe.history.redo_target().is_none();
        self.history.clear();
        passed
    }

    pub(crate) fn cancel_group(&mut self) -> bool {
        match self.history.cancel_target() {
            Cancel::NotOuter => return false,
            Cancel::Empty => {}
            Cancel::Restore(target) => {
                let target = target.clone();
                if self.restore(target, &mut SendChanges::new()).is_err() {
                    return false;
                }
            }
        }
        self.history.finish_cancel();
        true
    }

    fn commit_document(&mut self, document: ProjectDocument) -> Result<(), NotaResult> {
        let ids = self.tracks.iter().map(|track| track.id).collect::<Vec<_>>();
        self.commit_document_layout(
            document,
            &ids,
            Arc::clone(&self.cv_identities),
            Arc::clone(&self.routing_identities),
            Arc::clone(&self.rack_grains),
            None,
        )
    }

    fn commit_document_layout(
        &mut self,
        document: ProjectDocument,
        ids: &[i32],
        previous_cv: Arc<CvIdentities>,
        previous_routing: Arc<RoutingIdentities>,
        previous_grains: Arc<crate::rack::grain::Bindings>,
        pending: Option<PendingEdit<'_>>,
    ) -> Result<(), NotaResult> {
        let committing_software_tempo = matches!(pending, Some(PendingEdit::SoftwareTempoWrite));
        // A staged tempo change may already carry the sound state needed by this commit.
        let reuse_sound_handoff = committing_software_tempo
            && matches!(
                &self.gate_renderer,
                Some(RendererHandoff::Sound(_, SoundEdit::Clips))
            );
        if !reuse_sound_handoff
            && matches!(
                &self.gate_renderer,
                Some(RendererHandoff::Sound(..) | RendererHandoff::ExternalRoutes(_))
            )
        {
            self.ensure_renderer()?;
        }
        let revision = self.revision.checked_add(1).ok_or(NotaResult::Unknown)?;
        let old = self.document.manifest();
        let new = document.manifest();
        if self.automation_write.tempo_touched()
            && crate::automation::write::tempo_timeline_changed(old, new)
        {
            return Err(NotaResult::AlreadyRunning);
        }
        let (cv, next_cv) = previous_cv.reconcile(new, ids, self.next_cv_id)?;
        let routing = previous_routing.reconcile(&document, ids);
        let grains = previous_grains.reconcile(&routing, ids, self.rate)?;

        let same_tracks = ids
            .iter()
            .copied()
            .eq(self.tracks.iter().map(|track| track.id));
        let same_instruments = same_tracks
            && ids.iter().all(|&track| {
                self.routing_identities.query(track, -1, -1, 0, -1)
                    == routing.query(track, -1, -1, 0, -1)
            });
        let preserve_scope_history =
            same_tracks && matches!(pending, Some(PendingEdit::ModulatorAdded));
        let (sound_edit, pending_sample) = match pending {
            Some(PendingEdit::InstrumentParameter(edit)) => {
                let track = ids[edit.track];
                let identity = self.routing_identities.query(track, -1, -1, 0, -1);
                let continued = same_tracks
                    && identity.is_some()
                    && identity == routing.query(track, -1, -1, 0, -1);
                (
                    continued.then_some(SoundEdit::InstrumentParameter(edit)),
                    None,
                )
            }
            Some(PendingEdit::Sample(sample)) => (
                same_tracks.then(|| sound_edit(old, new)).flatten(),
                Some(sample),
            ),
            Some(PendingEdit::SoftwareTempoWrite) => (Some(SoundEdit::Clips), None),
            None if same_instruments
                && !self.recording.applying_midi_preview
                && ndms_engine::MidiPreview::only_notes_changed(&self.document, &document) =>
            {
                (Some(SoundEdit::MidiNotes), None)
            }
            Some(PendingEdit::ModulatorAdded | PendingEdit::FrozenTiming(_)) | None => (
                same_instruments.then(|| sound_edit(old, new)).flatten(),
                None,
            ),
        };
        let external_routes = same_instruments
            && self.playing
            && !self.recording.monitor.enabled()
            && only_external_midi_sources_changed(old, new);
        let route_replays = if self.playing && same_tracks {
            old["tracks"]
                .as_array()
                .into_iter()
                .flatten()
                .zip(new["tracks"].as_array().into_iter().flatten())
                .enumerate()
                .filter(|(_, (old, new))| {
                    crate::track_io::midi_source_indices(old)
                        .ne(crate::track_io::midi_source_indices(new))
                })
                .flat_map(|(receiver, (_, new))| {
                    std::iter::once(receiver).chain(crate::track_io::midi_source_indices(new))
                })
                .filter_map(|index| ids.get(index).copied())
                .collect::<BTreeSet<_>>()
        } else {
            BTreeSet::new()
        };
        let session_gates = same_instruments
            && only_session_compatible_track_fields_changed(
                old,
                new,
                self.recording.applying_midi_preview,
            );
        let sections_changed = old["sections"] != new["sections"];
        let meter_changed = old["transport"]["meterMarkers"] != new["transport"]["meterMarkers"]
            || old["transport"]["timeSigNumerator"] != new["transport"]["timeSigNumerator"]
            || old["transport"]["timeSigDenominator"] != new["transport"]["timeSigDenominator"];
        let tempo_changed = old["transport"]["bpm"] != new["transport"]["bpm"]
            || crate::transport::tempo::tempo_points(old)
                != crate::transport::tempo::tempo_points(new);
        if tempo_changed {
            TempoMap::from_manifest(new).map_err(|_| NotaResult::InvalidArg)?;
        }
        let mut playback = self.project_recording_view(&document, ids)?;
        grains.project(&mut playback, &routing, ids);
        let playback = &playback;
        // A rolling BPM drag follows the same samples. A stopped seek remains
        // at its selected beat while the authoring graph is replaced.
        let keep_sample_time = committing_software_tempo
            || (self.playing
                && old["transport"]["bpm"] != new["transport"]["bpm"]
                && crate::transport::tempo::tempo_points(old)
                    == crate::transport::tempo::tempo_points(new)
                && self.automation_write.held_tempo().is_none()
                && !self.tempo.has_tempo_lane());
        let tempo_change = if tempo_changed {
            self.playback_tempo_change(playback)?
                .map(|(tempo, position)| {
                    (
                        tempo,
                        if keep_sample_time {
                            self.position
                        } else {
                            position
                        },
                    )
                })
        } else {
            None
        };
        let overrides = self.streaming_overrides(playback, pending_sample)?;
        let activity = self
            .runtime
            .has_output()
            .then(|| self.routing_activity.prepare(&routing, ids));
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        let incompatible = self.hosted_live_incompatible();
        // Publish the new clock and its frozen audio together.
        let prior_timing = if let Some(PendingEdit::FrozenTiming(timing)) = pending {
            Some(self.freeze.swap_timing(timing))
        } else {
            None
        };
        if let Err(error) = self.runtime.publish_graph(
            crate::runtime::GraphSources {
                document: playback,
                overrides: &overrides,
                warp_build: &self.warp_build,
                track_ids: ids,
                custom: &self.custom.programs,
                freeze: &self.freeze,
                #[cfg(any(
                    unix,
                    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
                ))]
                hosted: Some(crate::runtime::HostedSources {
                    runtime: &mut self.hosted,
                    routing: &routing,
                    incompatible,
                }),
            },
            activity,
            if preserve_scope_history {
                GraphClock::ModulatorAdded
            } else if tempo_change.is_some() && !keep_sample_time {
                GraphClock::Beat
            } else if let Some(edit) = sound_edit {
                match edit {
                    SoundEdit::Clips => GraphClock::Sound(None),
                    SoundEdit::MidiNotes => GraphClock::MidiNotes,
                    SoundEdit::Instrument(track) => GraphClock::Sound(Some(track)),
                    SoundEdit::InstrumentParameter(edit) => GraphClock::InstrumentParameter(edit),
                }
            } else if external_routes {
                GraphClock::ExternalRoutes
            } else if session_gates {
                GraphClock::SessionGates
            } else if same_instruments && only_audio_routing_fields_changed(old, new) {
                GraphClock::Routing
            } else {
                GraphClock::Frame
            },
        ) {
            if let Some(timing) = prior_timing {
                self.freeze.swap_timing(timing);
            }
            return Err(error);
        }
        if same_tracks && self.live_midi.has_active_notes() {
            for (index, &id) in ids.iter().enumerate() {
                let bypassed =
                    |manifest: &Value| manifest["tracks"][index]["instrument"]["bypassed"] == true;
                if bypassed(old) != bypassed(new) {
                    self.live_midi.crossed_bypass(id);
                }
            }
        }
        let scopes = if preserve_scope_history {
            self.renderer
                .as_ref()
                .map(|renderer| {
                    let mut observers = renderer.modulator_observers();
                    observers.retain(|observer| observer.scope.is_some());
                    observers
                })
                .or_else(|| {
                    let (revision, scopes) = self.continued_scope_history.take()?;
                    (revision == self.revision).then_some(scopes)
                })
        } else {
            None
        };
        self.apply_playback_tempo(tempo_change);
        crate::recording::routed::reconcile(self, document.manifest(), ids);
        self.document = document;
        self.cv_identities = Arc::new(cv);
        self.routing_identities = Arc::new(routing);
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        {
            self.hosted
                .retain_direct(&self.document, &self.routing_identities, ids);
            self.runtime
                .sleep_inhibited
                .store(self.hosted.sleep_inhibited(), Ordering::Relaxed);
            self.hosted
                .reconcile_rack_hosts(&self.routing_identities, ids);
        }
        self.rack_grains = Arc::new(grains);
        self.next_cv_id = next_cv;
        self.revision = revision;
        self.imported_graph = None;
        for track in route_replays {
            if let Some(identity) = self.routing_identities.query(track, -1, -1, 0, -1) {
                self.live_midi.mark_route_replay(track, identity);
            }
        }
        if let Some(sound_edit) = sound_edit {
            if let Some(renderer) = self.renderer.take() {
                self.gate_renderer = Some(RendererHandoff::Sound(renderer, sound_edit));
            }
        } else if external_routes {
            if let Some(renderer) = self.renderer.take() {
                self.gate_renderer = Some(RendererHandoff::ExternalRoutes(renderer));
            }
        } else if session_gates {
            if let Some(renderer) = self.renderer.take() {
                self.gate_renderer = Some(RendererHandoff::Session(renderer));
            }
        } else {
            self.invalidate_renderer();
        }
        self.continued_scope_history = scopes
            .filter(|scopes| !scopes.is_empty())
            .map(|scopes| (revision, scopes));
        self.meters.clear();
        if sections_changed {
            self.section_names.clear();
        }
        if meter_changed {
            self.transport_runtime.meter_changed();
        }
        Ok(())
    }

    pub(crate) fn section_name_cache(&mut self) -> &mut Vec<Option<CString>> {
        &mut self.section_names
    }

    pub(crate) fn playing(&self) -> bool {
        self.playing
    }

    pub(crate) fn transport_anchor(&self) -> f64 {
        self.stop_anchor.beat(&self.tempo, self.rate)
    }

    pub(crate) fn set_playing(&mut self, playing: bool) {
        self.set_playing_at(playing, None);
    }

    fn set_playing_at(&mut self, playing: bool, stop_beat: Option<f64>) {
        if self.playing != playing || !playing {
            self.transport_runtime.playing_changed();
        }
        self.retain_published_transport();
        self.runtime.set_playing(playing, stop_beat);
        self.playing = playing;
        if !playing {
            self.gate_renderer = None;
            self.insert_continuation = None;
        }
    }

    fn has_pending_sound_edit(&self) -> bool {
        self.insert_continuation.is_some()
            || matches!(&self.gate_renderer, Some(RendererHandoff::Sound(..)))
    }

    pub(crate) fn stop_transport(&mut self) {
        if self.has_pending_sound_edit() {
            let _ = self.ensure_renderer();
        }
        self.set_playing_at(false, Some(self.transport_anchor()));
        if !self.runtime.has_output() {
            self.runtime.external_midi.synthetic.flush();
            self.runtime.external_midi.synthetic.pump();
        }
        self.live_midi.stop_playback_notes();
        crate::recording::routed::clear_presses(&mut self.recording, false);
        self.rewind_at_render = true;
    }

    pub(crate) fn set_mixer_pan_law(
        &mut self,
        law: PanLaw,
        checkpoint: bool,
    ) -> Result<(), NotaResult> {
        let value = match law {
            PanLaw::Balance => "balance",
            PanLaw::Stereo => "stereo",
        };
        let mut renderer = self.renderer.take();
        let result = self.update_manifest(checkpoint, |manifest| {
            manifest["mixer"]["panLaw"] = json!(value);
            Ok(())
        });
        if result.is_ok()
            && let Some(renderer) = renderer.as_mut()
        {
            renderer.set_pan_law(law, checkpoint);
        }
        self.renderer = renderer;
        result
    }

    pub(crate) fn rendered_master_controls(&self) -> Option<[f32; 2]> {
        self.renderer.as_ref().map(Renderer::master_controls)
    }

    pub(crate) fn bpm(&self) -> f64 {
        self.cached_session_renderer()
            .and_then(Renderer::scene_bpm_override)
            .unwrap_or_else(|| self.tempo.clock_bpm(self.position()))
    }

    pub(crate) fn flat_layout_bpm(&self) -> Option<f64> {
        (!self.tempo.has_tempo_lane() && self.automation_write.held_tempo().is_none())
            .then(|| flat_bpm(self.document.manifest()))
    }

    pub(crate) fn tempo_automated(&self) -> bool {
        self.tempo.has_tempo_lane() && !self.automation_write.tempo_touched()
    }

    pub(crate) fn set_bpm(&mut self, bpm: f64) -> Result<(), NotaResult> {
        if let Some(result) = crate::automation::write::move_tempo(self, bpm) {
            return result;
        }
        if self.tempo_automated() || !(1.0..=999.0).contains(&bpm) {
            return Err(NotaResult::InvalidArg);
        }
        let held = self.automation_write.held_tempo();
        let before = flat_bpm(self.document.manifest());
        let mut pin_frozen = Vec::new();
        if held.is_some() {
            self.automation_write.set_held_tempo(Some(bpm));
        } else if before != bpm && self.freeze.has_frozen() {
            for (index, track) in self.tracks.iter().enumerate() {
                let value = &self.document.manifest()["tracks"][index];
                if value["type"].as_i64().unwrap_or_default() == 0
                    && value["audioClips"].as_array().is_some_and(|clips| {
                        !clips.is_empty() && clips.iter().all(|clip| !warped(clip))
                    })
                {
                    pin_frozen.push(track.id);
                }
            }
        }
        let result = if before == bpm {
            if held.is_some_and(|previous| previous != bpm) {
                self.refresh_automation_view(false)
            } else {
                Ok(())
            }
        } else {
            let timing = (!pin_frozen.is_empty()).then(|| {
                self.freeze
                    .retained_timing(&pin_frozen, FrozenPlayback::flat(before))
            });
            self.update_manifest_with_timing(false, timing, |manifest| {
                manifest["transport"]["bpm"] = json!(bpm);
                if let Some(tracks) = manifest["tracks"].as_array_mut() {
                    for track in tracks {
                        place_audio_track(track, before, bpm, held.is_some());
                    }
                }
                Ok(())
            })
        };
        if result.is_err() {
            self.automation_write.set_held_tempo(held);
        }
        result
    }

    /// Make the clock of a landed scene the project's own, without an undo step. The running
    /// renderer already counts by the scene, so it stays (EngineSessionScenes.cpp 371-380).
    pub(crate) fn keep_scene_clock(&mut self) -> Result<(), NotaResult> {
        let Some(change) = self
            .renderer
            .as_mut()
            .and_then(Renderer::take_scene_clock_change)
        else {
            return Ok(());
        };
        self.scene_clock = Some(change);
        let running = self.renderer.take();
        // A Tempo lane leads the scene's tempo.
        let tempo = match change.bpm.filter(|_| !self.tempo_automated()) {
            Some(bpm) => self.set_bpm(bpm),
            None => Ok(()),
        };
        let meter = match change.meter {
            Some(meter) => self.edit_live_manifest(|manifest| {
                manifest["transport"]["timeSigNumerator"] = json!(meter.numerator);
                manifest["transport"]["timeSigDenominator"] = json!(meter.denominator);
                Ok(())
            }),
            None => Ok(()),
        };
        self.renderer = running;
        tempo.and(meter)
    }

    pub(crate) fn take_scene_clock(&mut self) -> Option<ndms_engine::SceneClockChange> {
        self.scene_clock.take()
    }

    // The C getters expose the last callback. The render graph and recording
    // controls already need the queued target before that next callback.
    fn retain_published_transport(&mut self) {
        if !self.runtime.has_output() && self.published_before_command.is_none() {
            self.published_before_command = Some((self.position(), self.playing));
        }
    }

    pub(crate) fn published_position(&self) -> f64 {
        self.published_before_command
            .map_or_else(|| self.position(), |v| v.0)
    }

    pub(crate) fn published_playing(&self) -> bool {
        self.published_before_command.map_or(self.playing, |v| v.1)
    }

    pub(crate) fn position(&self) -> f64 {
        if let Some(beat) = self.runtime.transport_beat() {
            return beat;
        }
        self.position.beat(&self.tempo, self.rate)
    }

    /// The part of a frame that the playhead is past its whole frame.
    pub(crate) fn frame_fraction(&self) -> f64 {
        self.position.phase()
    }

    /// The tempo that plays now, including a hand-held one.
    pub(crate) fn tempo(&self) -> &TempoMap {
        &self.tempo
    }

    pub(crate) fn seconds_at_beat(&self, beat: f64) -> f64 {
        self.tempo.seconds_at(beat)
    }

    pub(crate) fn beat_at_seconds(&self, seconds: f64) -> f64 {
        self.tempo.beat_at_seconds(seconds)
    }

    pub(crate) fn tempo_at(&self, beat: f64) -> f64 {
        self.tempo.bpm_at(beat)
    }

    fn playback_tempo_change(
        &self,
        document: &ProjectDocument,
    ) -> Result<Option<(TempoMap, ClockPosition)>, NotaResult> {
        let tempo =
            TempoMap::from_manifest(document.manifest()).map_err(|_| NotaResult::InvalidArg)?;
        if self.tempo == tempo {
            return Ok(None);
        }
        let position = ClockPosition::at_beat(&tempo, self.position(), self.rate)?;
        Ok(Some((tempo, position)))
    }

    fn apply_playback_tempo(&mut self, change: Option<(TempoMap, ClockPosition)>) {
        if let Some((tempo, position)) = change {
            self.tempo = tempo;
            self.position = position;
            // Device callbacks do not clear the offline pending seek.
            if self.pending_seek && !self.runtime.has_output() {
                self.stop_anchor = position;
            }
            self.transport_runtime.discontinuity();
        }
    }

    pub(crate) fn seek(&mut self, beat: f64) -> Result<(), NotaResult> {
        if !beat.is_finite() {
            return Err(NotaResult::InvalidArg);
        }
        if self.automation_write.tempo_written() {
            return Err(NotaResult::AlreadyRunning);
        }
        let beat = beat.max(0.0);
        let position = ClockPosition::at_beat(&self.tempo, beat, self.rate)?;
        crate::recording::seek_audio(self, beat)?;
        crate::transport::cancel_device_count_in(self);
        crate::recording::routed::clear_presses(&mut self.recording, true);
        self.retain_published_transport();
        self.move_playhead(position);
        self.stop_anchor = self.position;
        self.pending_seek = true;
        self.rewind_at_render = false;
        self.runtime.seek(beat);
        Ok(())
    }

    pub(crate) fn device_start_frame(&self, rate: u32) -> Result<u64, NotaResult> {
        // Only a seek that has not reached the renderer is still expressed in beats.
        if self.pending_seek {
            return Ok(ClockPosition::at_beat(&self.tempo, self.transport_anchor(), rate)?.frame());
        }
        Ok(if self.rewind_at_render {
            self.stop_anchor.frame()
        } else {
            self.position.frame()
        })
    }

    pub(crate) fn restore_device_position(&mut self, frame: u64, rate: u32) {
        // Closing the output is not a user seek. Retain the stop anchor and fractional sample.
        let mut resumed = self.position;
        resumed.advance(frame, 0, None);
        if f64::from(rate) != self.rate
            || crate::recording::seek_audio(self, resumed.beat(&self.tempo, rate)).is_err()
        {
            return;
        }
        crate::recording::routed::clear_presses(&mut self.recording, true);
        self.move_playhead(resumed);
        self.published_before_command = None;
        self.pending_seek = false;
    }

    fn move_playhead(&mut self, position: ClockPosition) {
        self.continued_scope_history = None;
        if let Some(renderer) = self.renderer.as_mut() {
            renderer.seek_with_phase(position.frame(), position.phase(), self.playing);
        }
        self.position = position;
        self.gate_renderer = None;
        self.insert_continuation = None;
        self.transport_runtime.discontinuity();
    }

    pub(crate) fn check_capture_format(
        &self,
        offline: bool,
        rate: Option<f64>,
    ) -> Result<(), NotaResult> {
        // The capture's mapping and routing latency are fixed at BeginFreeze or BeginBounce.
        if (offline != self.offline_mode || rate.is_some_and(|rate| rate != self.rate))
            && self.freeze.capture_track().is_some()
        {
            return Err(NotaResult::AlreadyRunning);
        }
        Ok(())
    }

    pub(crate) fn set_offline_render(
        &mut self,
        offline: bool,
        rate: f64,
    ) -> Result<(), NotaResult> {
        if self.runtime.running() {
            return Err(NotaResult::AlreadyRunning);
        }
        let rate = (rate != 0.0)
            .then(|| crate::processing_rate(rate))
            .transpose()?;
        self.check_capture_format(offline, rate)?;
        self.set_mode(offline, rate)
    }

    pub(crate) fn set_mode(&mut self, offline: bool, rate: Option<f64>) -> Result<(), NotaResult> {
        if let Some(rate) = rate
            && rate != self.rate
        {
            let published = (self.published_position(), self.published_playing());
            self.change_rate(rate)?;
            self.published_before_command = Some(published);
        }
        if self.runtime.running() {
            self.published_before_command = None;
        }
        self.offline_mode = offline;
        Ok(())
    }

    fn change_rate(&mut self, rate: f64) -> Result<(), NotaResult> {
        if rate != self.rate {
            if self.automation_write.tempo_written() {
                return Err(NotaResult::AlreadyRunning);
            }
            // The native callback sets its rate before draining seeks. Settled clocks keep samples.
            if self.pending_seek {
                self.position = ClockPosition::at_beat(&self.tempo, self.transport_anchor(), rate)?;
                self.stop_anchor = self.position;
            }
            self.rate = rate;
            if let Some(renderer) = self.renderer.take() {
                self.gate_renderer = Some(RendererHandoff::SampleRate(renderer));
            }
            self.transport_runtime.discontinuity();
        }
        Ok(())
    }

    pub(crate) fn sample_rate(&self) -> f64 {
        self.rate
    }

    pub(crate) fn frame(&self) -> u64 {
        self.position.frame()
    }

    pub(crate) fn song_sample(&self) -> f64 {
        self.position.samples()
    }

    pub(crate) fn prepare_simulated_hybrid(&mut self) -> Result<(), NotaResult> {
        if !self.playing
            || self.freeze.capture_track().is_some()
            || self.hosted_nodes_active()
            || self.recording.monitor.enabled()
        {
            self.detach_simulated_hybrid();
            return Ok(());
        }
        if self.renderer.is_some() && self.simulated_hybrid_revision == Some(self.revision) {
            return Ok(());
        }
        self.detach_simulated_hybrid();
        self.ensure_renderer()?;
        let document = self.playback_document()?;
        let frame = self.frame();
        let renderer = self.renderer.as_mut().expect("prepared renderer");
        let observer = match self
            .runtime
            .attach_simulated_hybrid(renderer, &document, frame)
        {
            Ok(observer) => observer,
            Err(error) => {
                self.renderer = None;
                return Err(error);
            }
        };
        self.simulated_hybrid_revision = Some(self.revision);
        self.runtime.update_simulated_hybrid(observer);
        Ok(())
    }

    pub(crate) fn detach_simulated_hybrid(&mut self) {
        if self.simulated_hybrid_revision.take().is_some() {
            if let Some(renderer) = &mut self.renderer
                && !renderer.disable_device_hybrid()
            {
                self.renderer = None;
            }
            self.runtime.update_simulated_hybrid(None);
        }
    }

    fn ensure_renderer(&mut self) -> Result<(), NotaResult> {
        if self.renderer.is_none() {
            let document = &self.playback_document()?;
            let monitor_document = if self.recording.monitor.enabled() && !self.runtime.running() {
                crate::recording::monitor::prepare_document(document)?
            } else {
                None
            };
            let document = monitor_document.as_ref().unwrap_or(document);
            let mut provider = self.warp_build.provider(self.rate);
            let mut renderer = match self.imported_graph.take() {
                Some((revision, graph))
                    if revision == self.revision
                        && graph.sample_rate() == self.rate
                        && std::ptr::eq(document.manifest(), self.document.manifest())
                        && !self.recording.active()
                        && !self.recording.monitor.enabled() =>
                {
                    *graph
                }
                _ => {
                    let overrides = self.streaming_overrides(document, None)?;
                    let frozen = self
                        .freeze
                        .playback_sources(document, self.rate, |id| self.track_index(id))
                        .map_err(|_| NotaResult::InvalidArg)?;
                    Renderer::prepare_with_warp(
                        document,
                        self.rate,
                        frozen,
                        &self.custom.programs,
                        StreamingPolicy::Memory,
                        &overrides,
                        &mut provider,
                    )
                    .map_err(|_| NotaResult::InvalidArg)?
                }
            };
            renderer.bind_sleep_inhibition(Arc::clone(&self.runtime.sleep_inhibited));
            #[cfg(any(
                unix,
                all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
            ))]
            self.hosted.bind_instrument_sleep(
                &mut renderer,
                &self.routing_identities,
                self.tracks.iter().map(|track| track.id),
            );
            renderer.seek_with_phase(self.frame(), self.position.phase(), false);
            renderer.capture_offline_midi_boundaries();
            // An edit goes on from the state the look-ahead reached, as in the pinned engine.
            if let Some(
                RendererHandoff::Session(previous)
                | RendererHandoff::ExternalRoutes(previous)
                | RendererHandoff::SampleRate(previous)
                | RendererHandoff::SceneInserted(previous, _)
                | RendererHandoff::Sound(previous, _),
            ) = &mut self.gate_renderer
            {
                previous.fence_ahead();
                previous.release_ahead(false);
            }
            if let Some((previous, ..)) = &mut self.insert_continuation {
                previous.fence_ahead();
                previous.release_ahead(false);
            }
            let mut retained_tracks = Vec::new();
            if !self.runtime.has_output() {
                renderer
                    .reserve_routed_capture(65_536)
                    .map_err(|_| NotaResult::Unknown)?;
            }
            if matches!(&self.gate_renderer, Some(RendererHandoff::Sound(..)))
                && let Some(RendererHandoff::Sound(mut previous, edit)) = self.gate_renderer.take()
            {
                match edit {
                    SoundEdit::Clips => renderer.continue_sound_from(&mut previous, None, |_| {}),
                    SoundEdit::MidiNotes => {
                        renderer
                            .observe_instruments()
                            .map_err(|_| NotaResult::Unknown)?;
                        if renderer.continue_midi_notes_from(&mut previous) {
                            retained_tracks.extend(0..self.tracks.len());
                        }
                    }
                    SoundEdit::Instrument(track) => {
                        renderer
                            .observe_instruments()
                            .map_err(|_| NotaResult::Unknown)?;
                        renderer.continue_sound_from(&mut previous, Some(track), |track| {
                            retained_tracks.push(track)
                        });
                    }
                    SoundEdit::InstrumentParameter(edit) => {
                        renderer
                            .observe_instruments()
                            .map_err(|_| NotaResult::Unknown)?;
                        if renderer.continue_instrument_parameter_from(&mut previous, edit) {
                            retained_tracks.push(edit.track);
                        }
                    }
                }
            }
            if let Some((mut previous, id, change)) = self.insert_continuation.take() {
                retained_tracks.extend(renderer.continue_insert_from(&mut previous, id, change));
            }
            if let Some(RendererHandoff::Session(previous)) = &mut self.gate_renderer {
                renderer.continue_gate_audio(previous);
            }
            renderer
                .observe_instruments()
                .map_err(|_| NotaResult::Unknown)?;
            if matches!(
                &self.gate_renderer,
                Some(RendererHandoff::ExternalRoutes(_))
            ) && let Some(RendererHandoff::ExternalRoutes(mut previous)) =
                self.gate_renderer.take()
            {
                let frame = renderer.position();
                if previous.position() == frame
                    && renderer.continue_external_routes_from(&mut previous)
                {
                    retained_tracks.extend(0..self.tracks.len());
                } else {
                    renderer.seek_with_phase(frame, self.position.phase(), false);
                }
            }
            renderer.enable_midi_effect_observation();
            crate::track_instrument::twin::replay_motion_arms(self, &renderer);
            renderer.enable_device_telemetry(self.runtime.device_telemetry_policy());
            renderer
                .observe_stereo(None)
                .map_err(|_| NotaResult::Unknown)?;
            renderer.observe_routing_activity(self.routing_activity_plan());
            if let Some(handoff) = self.gate_renderer.take() {
                let (mut previous, inserted) = match handoff {
                    RendererHandoff::Session(previous) => (previous, None),
                    RendererHandoff::SceneInserted(previous, at) => (previous, Some(at)),
                    RendererHandoff::Sound(..) | RendererHandoff::ExternalRoutes(_) => {
                        unreachable!("state transferred before observation")
                    }
                    RendererHandoff::SampleRate(mut previous) => {
                        renderer
                            .inherit_pending_live_midi(&mut previous)
                            .map_err(|_| NotaResult::InvalidArg)?;
                        (previous, None)
                    }
                };
                if previous.position() == self.frame() || previous.sample_rate() != self.rate {
                    renderer.continue_session_rows(&mut previous, inserted);
                }
            }
            if self.playing && self.live_midi.has_active_notes() {
                for source in renderer.midi_key_sources() {
                    if let Some(track) = self.track_id(source)
                        && let Some(identity) = self.routing_identities.query(track, -1, -1, 0, -1)
                    {
                        self.live_midi.mark_route_replay(track, identity);
                    }
                }
            }
            let synthetic = (!self.runtime.has_output()).then(|| {
                self.runtime.external_midi.synthetic.prepare(
                    document.manifest(),
                    self.tracks.iter().map(|track| track.id),
                    &mut renderer,
                )
            });
            self.live_midi
                .restore_pedals(self, &mut renderer, &retained_tracks);
            self.live_midi
                .restore_notes(self, &mut renderer, &retained_tracks, self.playing);
            self.live_midi.clear_route_replays();
            provider.commit();
            if let Some((revision, scopes)) = self.continued_scope_history.take()
                && revision == self.revision
            {
                for observer in scopes {
                    if let Some(scope) = observer.scope {
                        renderer.bind_scope_history(observer.node, observer.id, scope);
                    }
                }
            }
            if let Some(synthetic) = synthetic {
                self.runtime.external_midi.synthetic.commit(synthetic);
            }
            self.renderer = Some(renderer);
        }
        Ok(())
    }

    pub(crate) fn session_renderer(&mut self) -> Result<&mut Renderer, NotaResult> {
        self.ensure_renderer()?;
        self.recall_ahead();
        Ok(self.renderer.as_mut().expect("prepared renderer"))
    }

    pub(crate) fn cached_renderer(&self) -> Option<&Renderer> {
        self.renderer.as_ref()
    }

    pub(crate) fn cached_renderer_mut(&mut self) -> Option<&mut Renderer> {
        self.renderer.as_mut()
    }

    /// Take every track back from the look-ahead worker before a call reads or edits it.
    /// Calls that enter through access_rolling need this only for a prepared track.
    pub(crate) fn recall_ahead(&mut self) {
        if let Some(renderer) = &mut self.renderer {
            renderer.fence_ahead();
        }
    }

    pub(crate) fn cached_session_renderer(&self) -> Option<&Renderer> {
        self.renderer.as_ref().or(match &self.gate_renderer {
            Some(
                RendererHandoff::Session(renderer)
                | RendererHandoff::ExternalRoutes(renderer)
                | RendererHandoff::SampleRate(renderer)
                | RendererHandoff::SceneInserted(renderer, _)
                | RendererHandoff::Sound(renderer, _),
            ) => Some(renderer),
            None => None,
        })
    }

    pub(crate) fn strip_latency(&mut self, node: NodeId) -> Option<usize> {
        if self.runtime.running() {
            return self.runtime.strip_latency(node);
        }
        self.session_renderer().ok()?.strip_latency(node)
    }

    pub(crate) fn routing_activity_plan(&self) -> ndms_engine::RoutingActivityPlan {
        let tracks = self.tracks.iter().map(|track| track.id).collect::<Vec<_>>();
        self.routing_activity
            .prepare(&self.routing_identities, &tracks)
    }

    pub(crate) fn routing_activity_readback(
        &self,
    ) -> Option<&ndms_engine::RoutingActivityReadback> {
        if self.runtime.running() {
            return self.runtime.routing_activity_readback();
        }
        self.cached_renderer()?.routing_activity()
    }

    pub(crate) fn instrument_readback(&self) -> Option<&ndms_engine::InstrumentReadback> {
        if self.runtime.running() {
            return self.runtime.instrument_readback();
        }
        self.cached_renderer()?.instrument_readback()
    }

    pub(crate) fn stereo_readback(&self) -> Option<&ndms_engine::StereoReadback> {
        if self.runtime.running() {
            return self.runtime.stereo_readback();
        }
        self.cached_renderer()?.stereo_readback()
    }

    pub(crate) fn active_instrument_voices(&mut self, track: usize) -> Option<i32> {
        if self.runtime.running() {
            return self.runtime.instrument_readback()?.active_voices(track);
        }
        self.session_renderer()
            .ok()?
            .instrument_readback()?
            .active_voices(track)
    }

    pub(crate) fn rhythm_effect_observer(
        &mut self,
        track: i32,
        voice: i32,
        slot: i32,
    ) -> Option<&ndms_effects::EffectObserver> {
        let track = self.track_index(track)?;
        let voice = usize::try_from(voice).ok()?;
        let slot = usize::try_from(slot).ok()?;
        if self.runtime.running() {
            self.runtime.rhythm_effect_observer(track, voice, slot)
        } else {
            self.session_renderer()
                .ok()?
                .rhythm_effect_observer(track, voice, slot)
        }
    }

    pub(crate) fn effect_observer(
        &mut self,
        id: ndms_engine::EffectId,
    ) -> Option<&ndms_engine::EffectObserver> {
        if self.runtime.running() {
            self.runtime.effect_observer(id)
        } else {
            self.session_renderer().ok()?.effect_observer(id)
        }
    }

    pub(crate) fn effect_action(
        &mut self,
        id: ndms_engine::EffectId,
        action: i32,
        index: i32,
        value: f32,
    ) {
        let sender = if self.runtime.running() {
            self.runtime.effect_action_sender(id)
        } else {
            self.session_renderer()
                .ok()
                .and_then(|renderer| renderer.effect_action_sender(id))
        };
        if let Some(sender) = sender {
            sender.enqueue(action, index, value);
        }
    }

    /// The observer of the graph that plays now, if there is one.
    pub(crate) fn current_midi_effect_observer(
        &self,
        track: usize,
        slot: usize,
    ) -> Option<&ndms_engine::MidiEffectObserver> {
        if self.runtime.running() {
            self.runtime.midi_effect_observer(track, slot)
        } else {
            self.cached_session_renderer()?
                .midi_effect_observer(track, slot)
        }
    }

    pub(crate) fn midi_effect_observer(
        &mut self,
        track: i32,
        slot: i32,
    ) -> Option<&ndms_engine::MidiEffectObserver> {
        let track = self.track_index(track)?;
        let slot = usize::try_from(slot).ok()?;
        if self.runtime.running() {
            self.runtime.midi_effect_observer(track, slot)
        } else {
            self.session_renderer()
                .ok()?
                .midi_effect_observer(track, slot)
        }
    }

    pub(crate) fn read_modulator_scope(
        &self,
        node: NodeId,
        id: i32,
        out: &mut [ScopeSample],
    ) -> usize {
        if self.runtime.running() {
            return self
                .runtime
                .scope_observer(node, id)
                .map_or(0, |scope| scope.read(out));
        }
        if let Some(renderer) = &self.renderer {
            return renderer.read_modulator_scope(node, id, out);
        }
        self.continued_scope_history
            .as_ref()
            .filter(|(revision, _)| *revision == self.revision)
            .and_then(|(_, scopes)| {
                scopes
                    .iter()
                    .find(|scope| scope.node == node && scope.id == id)
            })
            .and_then(|observer| observer.scope.as_ref())
            .map_or(0, |scope| scope.read(out))
    }

    pub(crate) fn realtime_modulator_observer(
        &self,
        track: i32,
        id: i32,
    ) -> Option<(&ValueObserver, Option<&ScopeObserver>)> {
        let node = if track == MASTER_TRACK_ID {
            NodeId::Master
        } else {
            NodeId::Track(self.track_index(track)?)
        };
        self.runtime.modulator_observer(node, id)
    }

    pub(crate) fn route_live_midi(
        &mut self,
        events: &[ndms_engine::LiveMidiEvent],
    ) -> Result<(), NotaResult> {
        if let Some(result) = self.runtime.route_live_midi(events) {
            return result;
        }
        self.finish_deferred_rewind()?;
        self.session_renderer()?
            .queue_live_midi(events)
            .map_err(|_| NotaResult::InvalidArg)
    }

    pub(crate) fn delivered_live_midi(&mut self, track: usize, controller: u8) -> Option<f32> {
        if let Some(value) = self.runtime.live_midi_controller(track, controller) {
            return value;
        }
        self.cached_renderer()?
            .delivered_controller(track, controller)
    }

    /// Report whether the playhead went back to the loop start.
    pub(crate) fn wrap_pending_seam(&mut self) -> bool {
        let transport = &self.document.manifest()["transport"];
        if !self.playing || transport["loopOn"] != true {
            return false;
        }
        let Some(end) = transport["loopEnd"].as_f64() else {
            return false;
        };
        let end = self.tempo.sample_at(end, self.rate);
        // A half sample left at the beginning of a segment belongs to the next pass.
        if (end - 0.5..end).contains(&self.position.samples())
            && let Some(landing) = crate::transport::loop_landing(self, &self.tempo)
        {
            if let Some(renderer) = &mut self.renderer {
                renderer.wrap_to_loop_start();
            }
            self.position = landing;
            return true;
        }
        false
    }

    pub(crate) fn render_device(
        &mut self,
        out: &mut [[f32; 2]],
        cue: Option<&mut [[f32; 2]]>,
    ) -> Result<(f64, usize), NotaResult> {
        // A hosted graph seeks its own synchronous workers in render_arrangement.
        if self.pending_seek && self.playing && !self.hosted_nodes_active() {
            self.ensure_renderer()?;
            self.renderer
                .as_ref()
                .expect("prepared renderer")
                .preload_streaming_at(self.frame())
                .map_err(|_| NotaResult::Unknown)?;
        }
        self.simulated_device = true;
        let result = self.render(out, cue, None);
        self.simulated_device = false;
        result
    }

    pub(crate) fn finish_deferred_rewind(&mut self) -> Result<(), NotaResult> {
        if self.rewind_at_render {
            if self.has_pending_sound_edit() {
                self.ensure_renderer()?;
            }
            self.position = self.stop_anchor;
            self.continued_scope_history = None;
            if let Some(renderer) = &mut self.renderer {
                renderer.stop_with_phase(self.position.frame(), self.position.phase(), |_| {});
            }
            self.gate_renderer = None;
            self.insert_continuation = None;
            self.transport_runtime.discontinuity();
            self.rewind_at_render = false;
        }
        Ok(())
    }

    pub(crate) fn render(
        &mut self,
        out: &mut [[f32; 2]],
        cue: Option<&mut [[f32; 2]]>,
        rate: Option<f64>,
    ) -> Result<(f64, usize), NotaResult> {
        if let Some(rate) = rate {
            self.check_capture_format(self.offline_mode, Some(rate))?;
            self.change_rate(rate)?;
        }
        if !out.is_empty() {
            self.pending_seek = false;
            self.finish_deferred_rewind()?;
            crate::live_midi::flush_disarms(self)?;
        }
        if !out.is_empty()
            && matches!(&self.gate_renderer, Some(RendererHandoff::SampleRate(previous)) if previous.has_pending_live_midi())
        {
            self.ensure_renderer()?;
        }
        if !out.is_empty() && !self.playing && self.renderer.is_none() {
            let manifest = self.document.manifest();
            let has_modulation = |row: &Value| {
                row["modulators"]
                    .as_array()
                    .is_some_and(|rows| !rows.is_empty())
                    || row["cvLinks"]
                        .as_array()
                        .is_some_and(|rows| !rows.is_empty())
            };
            if self.live_midi.has_active_notes()
                || self.runtime.external_midi.synthetic.has_routes()
                || has_modulation(&manifest["master"])
                || manifest["tracks"]
                    .as_array()
                    .is_some_and(|rows| rows.iter().any(has_modulation))
            {
                self.ensure_renderer()?;
            }
        }
        let result = crate::transport::render(self, out, cue);
        if result.is_ok() && !out.is_empty() {
            self.published_before_command = None;
        }
        self.runtime.external_midi.synthetic.pump();
        result
    }

    #[cfg(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    pub(crate) fn hosted_nodes_active(&self) -> bool {
        if !self.hosted.has_approved_hosts() {
            return false;
        }
        let tracks = self.tracks.iter().map(|track| track.id).collect::<Vec<_>>();
        self.hosted.has_current_nodes(
            &self.document,
            &self.routing_identities,
            &tracks,
            Some(&self.freeze),
        )
    }

    #[cfg(not(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    )))]
    pub(crate) fn hosted_nodes_active(&self) -> bool {
        false
    }

    pub(crate) fn render_stopped_preview(
        &mut self,
        out: &mut [[f32; 2]],
        mut cue: Option<&mut [[f32; 2]]>,
        mut click: Option<&mut HostClick>,
    ) {
        if !out.is_empty() {
            self.meters.clear();
        }
        let handoff = self.has_pending_sound_edit();
        if handoff || (!out.is_empty() && self.renderer.is_none()) {
            let manifest = self.document.manifest();
            let has_points = |row: &Value| row.as_array().is_some_and(|points| !points.is_empty());
            let has_automation = |row: &Value| {
                row["automation"]
                    .as_array()
                    .is_some_and(|lanes| lanes.iter().any(|lane| has_points(&lane["points"])))
            };
            if handoff
                || click.is_some()
                || has_points(&manifest["masterVolumeAutomation"])
                || has_automation(&manifest["master"])
                || manifest["tracks"].as_array().is_some_and(|tracks| {
                    tracks.iter().any(|track| {
                        has_automation(track)
                            || ndms_instruments::Instrument::track_uses_stopped_idle_render(track)
                    })
                })
            {
                let _ = self.ensure_renderer();
            }
        }
        if let Some(renderer) = self.renderer.as_mut() {
            if let Some(click) = click.as_deref_mut() {
                renderer.swap_host_click(click);
            }
            if let Some(frames) = self.call.take() {
                renderer.begin_device_output_callback(frames);
            }
            renderer.process_live_preview(out, cue);
            if let Some(click) = click {
                renderer.swap_host_click(click);
            }
            if !out.is_empty() && renderer.has_mixer_automation() {
                crate::track_reads::invalidate();
            }
            let mut events = renderer.take_routed_capture();
            let _ = crate::recording::routed::capture(self, &mut events, false, None);
            self.renderer
                .as_mut()
                .expect("prepared renderer")
                .recycle_routed_capture(events);
        } else {
            out.fill([0.0; 2]);
            if let Some(cue) = &mut cue {
                cue.fill([0.0; 2]);
            }
            if let Some(click) = click {
                click.mix_stopped(out, cue);
            }
        }
    }

    #[cfg(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    fn offline_host(&mut self) -> Result<Option<HostedBlock<'_>>, NotaResult> {
        let document = self.playback_document()?;
        if self.runtime.running()
            || self.recording.active()
            || self.warp_build.is_deferred()
            || !self.streaming_overrides(&document, None)?.is_empty()
        {
            return Err(NotaResult::InvalidArg);
        }
        let tracks = self.ordered_track_ids();
        let renderer = self.hosted.offline_renderer(
            &document,
            self.rate,
            self.revision,
            self.offline_mode,
            &self.custom.programs,
            &self.routing_identities,
            &tracks,
            &self.freeze,
        )?;
        Ok(renderer.map(|renderer| HostedBlock {
            renderer,
            freeze: &mut self.freeze,
            meters: &mut self.meters,
        }))
    }

    pub(crate) fn prepare_freeze_capture(&mut self, track: usize) -> Result<usize, NotaResult> {
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        if self.hosted_nodes_active()
            && let Some(HostedBlock { renderer, .. }) = self.offline_host()?
        {
            return renderer
                .prepare_track_capture(track)
                .map_err(|_| NotaResult::InvalidArg);
        }
        let renderer = self.session_renderer()?;
        renderer
            .prepare_track_capture(track)
            .map_err(|_| NotaResult::InvalidArg)?;
        renderer
            .track_tap_latency(track)
            .ok_or(NotaResult::InvalidArg)
    }

    pub(crate) fn render_arrangement(
        &mut self,
        out: &mut [[f32; 2]],
        cue: Option<&mut [[f32; 2]]>,
        loop_record_replace: bool,
        mut click: Option<&mut HostClick>,
    ) -> Result<(), NotaResult> {
        let first_frame = self.frame();
        let mut monitor = crate::recording::monitor::Block::prepare(self, out.len())?;
        if !self.playing && monitor.is_none() {
            self.render_stopped_preview(out, cue, click);
            return Ok(());
        }
        let loop_landing = crate::transport::loop_landing(self, &self.tempo);
        let capture_track = if cue.is_none() {
            self.freeze
                .capture_track()
                .and_then(|id| self.track_index(id))
        } else {
            None
        };
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        if self.hosted_nodes_active() {
            let phase = self.position.phase();
            if monitor.is_some() {
                return Err(NotaResult::InvalidArg);
            }
            if let Some(HostedBlock {
                renderer,
                freeze,
                meters,
            }) = self.offline_host()?
            {
                if renderer.position() != first_frame || renderer.sample_phase() != phase {
                    renderer
                        .seek_with_phase(first_frame, phase)
                        .map_err(|_| NotaResult::Unknown)?;
                }
                if let Some(click) = click.as_deref_mut() {
                    renderer.swap_host_click(click);
                }
                let rendered = if let Some(track) = capture_track {
                    meters.clear();
                    freeze
                        .process_capture(renderer.sample_rate(), out, |block, tap| match tap {
                            Some(tap) => renderer.process_freeze_tap(block, track, tap),
                            None => renderer.process(block),
                        })
                        .map_err(|_| NotaResult::Unknown)
                } else {
                    meters.render_hosted(renderer, out, cue)
                };
                if let Some(click) = click {
                    renderer.swap_host_click(click);
                }
                rendered?;
                let frame = renderer.position();
                self.position.advance(frame, out.len(), loop_landing);
                crate::recording::finish_taps(self);
                self.renderer = None;
                return Ok(());
            }
        }
        self.ensure_renderer()?;
        let mut session_changes = Vec::new();
        let mut recorded = Ok(());
        let record_clock = self.playing && crate::recording::wants_session_clock(&self.recording);
        let renderer = self.renderer.as_mut().expect("prepared renderer");
        if let Some(frames) = self.call.take() {
            renderer.begin_device_output_callback(frames);
        }
        if record_clock {
            renderer
                .observe_session_clock(out.len())
                .map_err(|_| NotaResult::Unknown)?;
        }
        if let Some(click) = click.as_deref_mut() {
            renderer.swap_host_click(click);
        }
        let rendered = if let Some(track) = capture_track {
            self.freeze
                .process_capture(renderer.sample_rate(), out, |block, tap| match tap {
                    Some(tap) => renderer.process_offline_freeze_tap(block, track, tap),
                    None => renderer.process_offline(block),
                })
                .map_err(|_| NotaResult::Unknown)
        } else {
            self.meters.render(
                (renderer, &mut self.render_workers, self.simulated_device),
                out,
                cue,
                |change| session_changes.push(change),
                |node, block| {
                    if recorded.is_ok() {
                        recorded = crate::recording::append_bus(&mut self.recording, node, block);
                    }
                },
                monitor.as_mut().map(|monitor| (monitor, self.playing)),
            )
        };
        if let Some(click) = click {
            renderer.swap_host_click(click);
        }
        rendered?;
        if renderer.faulted() {
            return Err(NotaResult::Unknown);
        }
        self.position
            .advance(renderer.position(), out.len(), loop_landing);
        if !out.is_empty() && renderer.has_mixer_automation() {
            // Applied faders can change without advancing the edit revision.
            crate::track_reads::invalidate();
        }
        if record_clock {
            crate::recording::observe_session_clock(&mut self.recording, renderer)?;
        }
        let mut events = renderer.take_routed_capture();
        crate::recording::finish_taps(self);
        for change in &session_changes {
            crate::recording::session_transition(self, change);
        }
        let routed = events.enabled();
        let replace = (self.playing && routed && recorded.is_ok()).then_some(loop_record_replace);
        let captured = crate::recording::routed::capture(self, &mut events, self.playing, replace);
        self.renderer
            .as_mut()
            .expect("prepared renderer")
            .recycle_routed_capture(events);
        captured.and(recorded)?;
        if self.playing && !routed {
            crate::recording::advance_arrangement(
                self,
                crate::recording::ArrangementAdvance::Rendered {
                    first_frame,
                    frames: out.len(),
                },
                loop_record_replace,
            );
        }
        Ok(())
    }
}

fn equal_except(left: &Value, right: &Value, excluded: &[&str]) -> bool {
    let (Some(left), Some(right)) = (left.as_object(), right.as_object()) else {
        return false;
    };
    left.iter()
        .filter(|(key, _)| !excluded.contains(&key.as_str()))
        .eq(right
            .iter()
            .filter(|(key, _)| !excluded.contains(&key.as_str())))
}

fn only_external_midi_sources_changed(before: &Value, after: &Value) -> bool {
    if before == after || !equal_except(before, after, &["tracks"]) {
        return false;
    }
    let (Some(before), Some(after)) = (before["tracks"].as_array(), after["tracks"].as_array())
    else {
        return false;
    };
    before.len() == after.len()
        && before.iter().zip(after).all(|(old, new)| {
            old == new
                || old["instrument"]["kind"] == 19
                    && equal_except(old, new, &["midiFrom", "midiFromTracks"])
        })
}

fn only_audio_routing_fields_changed(before: &Value, after: &Value) -> bool {
    if before == after || !equal_except(before, after, &["tracks"]) {
        return false;
    }
    let (Some(before), Some(after)) = (before["tracks"].as_array(), after["tracks"].as_array())
    else {
        return false;
    };
    before.len() == after.len()
        && before.iter().zip(after).all(|(old, new)| {
            equal_except(old, new, &["mainOutput", "groupId", "sends", "sendPre"])
        })
}

fn sound_edit(before: &Value, after: &Value) -> Option<SoundEdit> {
    if !equal_except(before, after, &["tracks"]) {
        return None;
    }
    let before = before["tracks"].as_array()?;
    let after = after["tracks"].as_array()?;
    let mut edit = None;
    for (track, (left, right)) in before.iter().zip(after).enumerate() {
        if left == right {
            continue;
        }
        if !equal_except(left, right, &["audioClips", "instrument"]) {
            return None;
        }
        let (left, right) = (&left["instrument"], &right["instrument"]);
        if left != right {
            if matches!(edit, Some(SoundEdit::Instrument(_)))
                || !(equal_except(left, right, &["bypassed"])
                    || left["kind"] == 12 && equal_except(left, right, &["voiceSamples"])
                    || left["kind"] == 1 && equal_except(left, right, &["state"]))
            {
                return None;
            }
            edit = Some(SoundEdit::Instrument(track));
        } else if edit.is_none() {
            edit = Some(SoundEdit::Clips);
        }
    }
    edit
}

fn only_session_compatible_track_fields_changed(
    before: &Value,
    after: &Value,
    midi_preview: bool,
) -> bool {
    let (Some(before), Some(after)) = (before.as_object(), after.as_object()) else {
        return false;
    };
    if !before
        .iter()
        .filter(|(key, _)| *key != "tracks" && *key != "session")
        .eq(after
            .iter()
            .filter(|(key, _)| *key != "tracks" && *key != "session"))
    {
        return false;
    }
    let session_field = |key: &str| !matches!(key, "launchQuant" | "follow");
    let before_session = before.get("session").and_then(Value::as_object);
    let after_session = after.get("session").and_then(Value::as_object);
    if !before_session
        .into_iter()
        .flatten()
        .filter(|(key, _)| session_field(key))
        .eq(after_session
            .into_iter()
            .flatten()
            .filter(|(key, _)| session_field(key)))
    {
        return false;
    }
    let (Some(before), Some(after)) = (
        before.get("tracks").and_then(Value::as_array),
        after.get("tracks").and_then(Value::as_array),
    ) else {
        return false;
    };
    before.len() == after.len()
        && before.iter().zip(after).all(|(left, right)| {
            let (Some(left), Some(right)) = (left.as_object(), right.as_object()) else {
                return false;
            };
            let retained = |key: &str| match key {
                "midiClips" => !midi_preview,
                "mute"
                | "solo"
                | "muteBeforeSolo"
                | "armed"
                | "midiInputs"
                | "midiInputUid"
                | "midiInputChannel"
                | "midiInputAllChannels"
                | "articulationMap"
                | "abiArticulationMapJson"
                | "sessionSlots"
                | "sessionTakeLengths"
                | "sessionLandingRules"
                | "sessionNoStop" => false,
                _ => true,
            };
            left.iter()
                .filter(|(key, _)| retained(key))
                .eq(right.iter().filter(|(key, _)| retained(key)))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_route_publication_requires_unchanged_midi_and_transport() {
        let before = json!({
            "transport": {"bpm":120},
            "tracks": [{"mainOutput":-1,"midiFromTracks":[1]}, {"type":1}]
        });
        let mut after = before.clone();
        after["tracks"][0]["mainOutput"] = json!(1);
        assert!(only_audio_routing_fields_changed(&before, &after));

        after["tracks"][0]["midiFromTracks"] = json!([]);
        assert!(!only_audio_routing_fields_changed(&before, &after));
        after["tracks"][0]["midiFromTracks"] = json!([1]);
        after["transport"]["bpm"] = json!(90);
        assert!(!only_audio_routing_fields_changed(&before, &after));
    }

    #[test]
    fn imported_audio_respects_rate_seek_aliases_and_edits_before_first_render() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("import.wav");
        Audio {
            sample_rate: 48_000,
            frames: vec![[0.5, -0.25]; 4_800],
        }
        .write_wav(&path)
        .unwrap();
        let started = |rate: f64| {
            let mut engine = Engine::new();
            let track = engine.add_track().unwrap();
            assert_eq!(engine.add_audio(track, &path, 1.0), Some(0));
            assert_eq!(engine.sample_rate(), DEFAULT_RATE);
            assert!(engine.cached_renderer().is_none());
            assert_eq!(
                engine.imported_graph.as_ref().unwrap().1.sample_rate(),
                48_000.
            );
            engine.set_offline_render(true, rate).unwrap();
            engine.seek(1.).unwrap();
            assert!(engine.imported_graph.is_some());
            (engine, track)
        };
        let play = |mut engine: Engine| {
            let mut pcm = [[0.; 2]; 128];
            engine.set_playing(true);
            engine.render(&mut pcm, None, None).unwrap();
            assert_eq!(
                engine.cached_renderer().unwrap().sample_rate(),
                engine.sample_rate()
            );
            pcm
        };
        for rate in [48_000., 44_100.] {
            let (engine, _) = started(rate);
            let (mut slow, _) = started(rate);
            slow.invalidate_renderer();
            let pcm = play(engine);
            assert_eq!(pcm, play(slow));
            assert!(pcm.iter().any(|f| f[0] > 0.1 && f[1] < -0.05));
        }
        let (mut edited, track) = started(48_000.);
        edited.set_track_field(track, "volume", json!(0.)).unwrap();
        assert!(edited.imported_graph.is_none());
        assert_eq!(play(edited), [[0.; 2]; 128]);

        let (mut batch, track) = started(48_000.);
        assert_eq!(batch.add_audio(track, &path, 1.), Some(1));
        assert!(batch.imported_graph.is_none());
        let mixed = play(batch);
        assert!(mixed.iter().any(|f| f[0] > 0.6 && f[1] < -0.3));
    }

    #[test]
    fn resident_clips_keep_imported_audio_after_the_source_is_unlinked() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("short-lived.wav");
        let mut engine = Engine::new();
        let track = engine.add_track().unwrap();
        Audio {
            sample_rate: 44_100,
            frames: vec![[0.5, -0.25]; 1024],
        }
        .write_wav(&path)
        .unwrap();
        assert_eq!(engine.add_audio(track, &path, 0.), Some(0));
        fs::remove_file(&path).unwrap();
        engine.set_playing(true);
        for bpm in [120., 100.] {
            engine.set_bpm(bpm).unwrap();
            engine.seek(0.).unwrap();
            let mut pcm = [[0.; 2]; 128];
            engine.render(&mut pcm, None, None).unwrap();
            assert!(
                pcm.iter()
                    .any(|[left, right]| *left > 0.1 && *right < -0.05)
            );
        }
    }

    #[test]
    fn offline_clock_defaults_to_44100_until_a_rate_is_selected() {
        let mut engine = Engine::new();
        engine.set_bpm(120.).unwrap();
        engine.set_playing(true);
        engine
            .render(&mut vec![[0.; 2]; 22_050], None, None)
            .unwrap();
        assert!((engine.position() - 1.).abs() < 1e-10);
        engine
            .render(&mut vec![[0.; 2]; 12_000], None, Some(48_000.0))
            .unwrap();
        engine
            .render(&mut vec![[0.; 2]; 12_000], None, None)
            .unwrap();
        assert_eq!(engine.frame(), 22_050 + 24_000);
        assert!((engine.position() - 46_050. / 24_000.).abs() < 1e-10);
    }

    #[test]
    fn first_explicit_offline_rate_retains_pending_midi_once() {
        use ndms_engine::{LiveMidiEvent, LiveMidiKind, MidiWireEvent};

        let mut engine = Engine::new();
        engine
            .add_track_row(json!({"type":1,"instrument":{"kind":0}}))
            .unwrap();
        let mut output = [[0.0; 2]; 256];
        let event = |kind| {
            LiveMidiEvent::new(MidiWireEvent {
                frame_offset: 0,
                track: 0,
                role: 0,
                channel: 0,
                kind,
            })
        };
        engine
            .route_live_midi(&[event(LiveMidiKind::NoteOn {
                note_id: 1,
                pitch: 69,
                velocity: ndms_midi::normalized_velocity(101),
            })])
            .unwrap();
        engine.render(&mut output, None, Some(48_000.0)).unwrap();
        assert!(output.iter().flatten().any(|sample| sample.abs() > 0.001));
        assert_eq!(
            engine.instrument_readback().unwrap().sounding_notes(0),
            Some([0, 1 << 5])
        );
        assert_eq!(engine.frame(), 0);

        engine
            .route_live_midi(&[event(LiveMidiKind::NoteOff {
                note_id: 1,
                pitch: 69,
                velocity: 0,
            })])
            .unwrap();
        engine.render(&mut output, None, Some(48_000.0)).unwrap();
        assert_eq!(
            engine.instrument_readback().unwrap().sounding_notes(0),
            Some([0, 0])
        );
    }

    #[test]
    fn stopped_preview_keeps_flux_and_monolith_pedal_takes_sample_identical() {
        use ndms_engine::{LiveMidiEvent, LiveMidiKind, MidiWireEvent};

        fn send(engine: &mut Engine, kind: LiveMidiKind) {
            engine
                .route_live_midi(&[LiveMidiEvent::new(MidiWireEvent {
                    frame_offset: 0,
                    track: 0,
                    role: 0,
                    channel: 0,
                    kind,
                })])
                .unwrap();
        }

        fn render(engine: &mut Engine, blocks: usize) -> Vec<[f32; 2]> {
            let mut audio = vec![[0.0; 2]; blocks * 512];
            for block in audio.chunks_mut(512) {
                engine.render(block, None, None).unwrap();
            }
            audio
        }

        fn take(kind: u32, pedal: bool) -> (Vec<[f32; 2]>, Vec<[f32; 2]>) {
            let mut engine = Engine::new();
            engine
                .add_track_row(json!({"type": 1, "instrument": {"kind": kind}}))
                .unwrap();
            assert!(
                render(&mut engine, 2)
                    .iter()
                    .all(|frame| *frame == [0.0; 2])
            );
            let sustain = |value| LiveMidiKind::ControlChange {
                controller: 64,
                value,
            };
            let release = LiveMidiKind::NoteOff {
                note_id: 1,
                pitch: 60,
                velocity: 0,
            };
            if pedal {
                send(&mut engine, sustain(127));
            }
            render(&mut engine, 1);
            send(
                &mut engine,
                LiveMidiKind::NoteOn {
                    note_id: 1,
                    pitch: 60,
                    velocity: ndms_midi::normalized_velocity(114),
                },
            );
            render(&mut engine, 16);
            if pedal {
                send(&mut engine, release);
            }
            let held = render(&mut engine, 16);
            send(&mut engine, if pedal { sustain(0) } else { release });
            let released = render(&mut engine, 24);
            assert_eq!(engine.frame(), 0);
            (held, released)
        }

        for kind in [11, 13] {
            let held = take(kind, false);
            let pedalled = take(kind, true);
            assert!(held.0.iter().flatten().any(|sample| sample.abs() > 0.01));
            for (phase, expected, actual) in [
                ("held", held.0, pedalled.0),
                ("release", held.1, pedalled.1),
            ] {
                let error = expected
                    .iter()
                    .flatten()
                    .zip(actual.iter().flatten())
                    .map(|(a, b)| (a - b).abs())
                    .fold(0.0, f32::max);
                assert_eq!(error, 0.0, "instrument {kind}, {phase}");
            }
        }
    }

    #[test]
    fn master_routing_identity_exists_before_edits_and_changes_after_reset() {
        let mut engine = Engine::new();
        let master = |engine: &Engine| {
            engine
                .routing_identities
                .query(MASTER_TRACK_ID, -1, -1, 4, -1)
                .unwrap()
        };
        let original = master(&engine);
        assert_ne!(original, 0);
        engine.reset();
        assert_ne!(master(&engine), original);
    }

    #[test]
    fn cv_identity_restores_with_history_and_is_never_persisted() {
        fn add_route(engine: &mut Engine, track: i32) -> u64 {
            engine
                .edit_manifest(|doc| {
                    doc["tracks"][0]["cvLinks"] =
                        json!([{"source": 1, "targetTrack": -1, "targetKind": 0}]);
                    Ok(())
                })
                .unwrap();
            engine.cv_route_id(track, 0).unwrap()
        }

        let mut engine = Engine::new();
        let track = engine.add_track().unwrap();
        let first = add_route(&mut engine, track);
        assert_eq!(engine.cv_route_id(track, 0), Some(first));
        assert!(
            engine.document().manifest()["tracks"][0]["cvLinks"][0]
                .get("routingIdentity")
                .is_none()
        );
        engine
            .edit_cv_route_preserving_id(engine.document().clone(), track, 0, |manifest| {
                manifest["tracks"][0]["cvLinks"][0]["targetTrack"] = json!(-2);
                Ok(())
            })
            .unwrap();
        assert_eq!(engine.cv_route_id(track, 0), Some(first));
        assert_eq!(
            engine.document().manifest()["tracks"][0]["cvLinks"][0]["targetTrack"],
            -2
        );
        engine.undo().unwrap();
        assert_eq!(engine.cv_route_id(track, 0), Some(first));
        assert_eq!(
            engine.document().manifest()["tracks"][0]["cvLinks"][0]["targetTrack"],
            -1
        );
        engine.undo().unwrap();
        assert_eq!(engine.cv_route_id(track, 0), None);
        engine.redo().unwrap();
        assert_eq!(engine.cv_route_id(track, 0), Some(first));

        engine.reset();
        let track = engine.add_track().unwrap();
        assert!(add_route(&mut engine, track) > first);
    }

    #[test]
    fn shared_edit_preserves_identity_and_validates_tempo_before_publishing() {
        let mut engine = Engine::new();
        let track = engine.add_track().unwrap();
        engine.seek(2.0).unwrap();
        let before = engine.revision;
        engine.set_bpm(90.0).unwrap();
        assert_eq!(engine.revision, before + 1);
        assert_eq!(engine.track_id(0), Some(track));
        assert_eq!(engine.position(), 2.0);
        assert_eq!(engine.bpm(), 90.0);
        assert_eq!(engine.document().manifest()["transport"]["bpm"], 90.0);
        assert_eq!(
            engine.edit_manifest(|doc| {
                doc["transport"]["bpm"] = json!(-1);
                Ok(())
            }),
            Err(NotaResult::InvalidArg)
        );
        assert_eq!(
            engine.edit_manifest(|doc| {
                doc["tracks"] = json!([]);
                Ok(())
            }),
            Err(NotaResult::InvalidArg)
        );
        assert_eq!(engine.revision, before + 1);
        assert_eq!(engine.track_id(0), Some(track));
        assert_eq!(engine.bpm(), 90.0);
    }
}

#[cfg(test)]
#[test]
fn offline_gate_edits_keep_session_slot_phase() {
    let mut engine = Engine::new();
    let track = engine
        .add_track_row(json!({
            "type":1,"instrument":{"kind":0},
            "sessionSlots":[{"scene":0,"lengthBeats":1.0,"notes":[{"pitch":60,"length":0.5}]}]
        }))
        .unwrap();
    engine
        .edit_live_manifest(|manifest| {
            manifest["sceneCount"] = json!(1);
            manifest["session"] = json!({"launchQuant":0});
            Ok(())
        })
        .unwrap();
    engine.set_playing(true);
    engine.session_renderer().unwrap().queue_slot(0, 0).unwrap();
    engine
        .render(&mut [[0.0; 2]; 240], None, Some(48_000.0))
        .unwrap();
    for (mute, expected) in [(true, 320), (false, 400)] {
        engine.set_track_field(track, "mute", json!(mute)).unwrap();
        engine
            .render(&mut [[0.0; 2]; 80], None, Some(48_000.0))
            .unwrap();
        assert_eq!(engine.frame(), expected);
        let (scene, phase, gain) = engine
            .cached_renderer()
            .unwrap()
            .active_slot_capture(0, expected)
            .unwrap();
        assert_eq!((scene, gain), (0, 1.0));
        assert!((phase - expected as f64 / 24_000.0).abs() < 1e-9);
    }
    for (install, expected) in [(true, 480), (false, 560)] {
        engine
            .edit_manifest(|manifest| {
                let row = manifest["tracks"][0].as_object_mut().unwrap();
                if install {
                    row.insert("articulationMap".into(), json!({
                        "version":1,"format":"nota-articulation-map",
                        "articulations":[{"id":1,"actions":[{"kind":"keyswitch","data1":24,"data2":1}]}]
                    }));
                    row.insert("abiArticulationMapJson".into(), json!("{ }"));
                } else {
                    row.remove("articulationMap");
                    row.remove("abiArticulationMapJson");
                }
                Ok(())
            })
            .unwrap();
        engine
            .render(&mut [[0.0; 2]; 80], None, Some(48_000.0))
            .unwrap();
        let (_, phase, _) = engine
            .cached_renderer()
            .unwrap()
            .active_slot_capture(0, expected)
            .unwrap();
        assert!((phase - expected as f64 / 24_000.0).abs() < 1e-9);
    }
}

#[cfg(test)]
#[path = "automation/tempo_write_tail_test.rs"]
mod tempo_write_tail_test;
