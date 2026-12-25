// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    collections::{HashMap, HashSet},
    ffi::CString,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

use ndms_engine::{PanLaw, Renderer};
use ndms_media::Audio;
use ndms_project::ProjectDocument;
use ndms_transport::TempoMap;
use serde_json::{Value, json};

use crate::{
    NotaClipInfo, NotaResult, NotaTrackInfo,
    gestures::{Key as MixKey, Values as MixValues},
    history::History,
    mixer::Meters,
};

pub(crate) const MASTER_TRACK_ID: i32 = 1_000_000;
const DEFAULT_RATE: u32 = 48_000;

#[derive(Clone, Default)]
struct Track {
    id: i32,
    structural_revision: u64,
    mute_before_solo: bool,
}

pub(crate) struct SampleAsset {
    pub(crate) id: i64,
    pub(crate) path: PathBuf,
    pub(crate) audio: Arc<Audio>,
    pub(crate) channels: u16,
}

struct PendingSample {
    asset: Arc<SampleAsset>,
    allocated: bool,
    next: i64,
}

#[derive(Clone)]
pub(crate) struct Snapshot {
    document: ProjectDocument,
    tracks: Vec<Track>,
    structural: bool,
    mix: MixValues,
}

pub(crate) struct Engine {
    document: ProjectDocument,
    revision: u64,
    tracks: Vec<Track>,
    next_track_id: i32,
    samples: HashMap<PathBuf, Arc<SampleAsset>>,
    generated_samples: Vec<tempfile::TempDir>,
    next_sample_id: i64,
    next_take_id: i32,
    section_names: Vec<Option<CString>>,
    tempo: TempoMap,
    renderer: Option<Renderer>,
    rate: u32,
    frame: u64,
    playing: bool,
    offline_mode: bool,
    pub(crate) history: History<Snapshot>,
    pub(crate) meters: Meters,
    pub(crate) audio: crate::audio::AudioState,
    pub(crate) runtime: crate::runtime::Runtime,
    pub(crate) custom: crate::custom::CustomState,
    pub(crate) preset_tags: crate::custom::PresetTags,
    pub(crate) device_clipboard: crate::device_links::Clipboard,
    pub(crate) freeze: crate::freeze::FreezeState,
    pub(crate) live_midi: crate::live_midi::LiveMidi,
    pub(crate) recording: crate::recording::RecordingState,
    pub(crate) transport_runtime: crate::transport::Runtime,
    pub(crate) note_expressions: Vec<Vec<crate::track_clip::NotaExprPoint>>,
    pub(crate) track_clipboard: Option<crate::tracks::TrackClipboard>,
    pub(crate) track_io: crate::track_io::Runtime,
    next_modulator_ids: HashMap<i32, i32>,
    mix_gestures: HashMap<i32, (u64, MixValues)>,
    next_mix_gesture: i32,
}

impl Engine {
    pub(crate) fn new() -> Self {
        let document = ProjectDocument::new();
        let tempo = TempoMap::from_manifest(document.manifest()).expect("valid empty project");
        Self {
            document,
            revision: 0,
            tracks: Vec::new(),
            next_track_id: 1,
            samples: HashMap::new(),
            generated_samples: Vec::new(),
            next_sample_id: 1,
            next_take_id: 1,
            section_names: Vec::new(),
            tempo,
            renderer: None,
            rate: DEFAULT_RATE,
            frame: 0,
            playing: false,
            offline_mode: false,
            history: History::default(),
            meters: Meters::default(),
            audio: crate::audio::AudioState::default(),
            runtime: crate::runtime::Runtime::default(),
            custom: crate::custom::CustomState::default(),
            preset_tags: crate::custom::PresetTags::default(),
            device_clipboard: crate::device_links::Clipboard::default(),
            freeze: crate::freeze::FreezeState::default(),
            live_midi: crate::live_midi::LiveMidi::default(),
            recording: crate::recording::RecordingState::default(),
            transport_runtime: crate::transport::Runtime::default(),
            note_expressions: Vec::new(),
            track_clipboard: None,
            track_io: crate::track_io::Runtime::default(),
            next_modulator_ids: HashMap::new(),
            mix_gestures: HashMap::new(),
            next_mix_gesture: 1,
        }
    }

    pub(crate) fn reset(&mut self) {
        let Some(revision) = self.revision.checked_add(1) else {
            return;
        };
        let next = self.next_track_id;
        let next_sample = self.next_sample_id;
        let next_take = self.next_take_id;
        let next_mix_gesture = self.next_mix_gesture;
        let rate = self.rate;
        let offline_mode = self.offline_mode;
        let mut history = std::mem::take(&mut self.history);
        let audio = std::mem::take(&mut self.audio);
        let mut runtime = std::mem::take(&mut self.runtime);
        let preset_tags = std::mem::take(&mut self.preset_tags);
        let track_io = std::mem::take(&mut self.track_io);
        let mut transport_runtime = std::mem::take(&mut self.transport_runtime);
        transport_runtime.reset_project();
        let expressions = std::mem::take(&mut self.note_expressions);
        history.clear();
        *self = Self::new();
        self.revision = revision;
        self.next_track_id = next;
        self.next_sample_id = next_sample;
        self.next_take_id = next_take;
        self.next_mix_gesture = next_mix_gesture;
        self.rate = rate;
        self.offline_mode = offline_mode;
        self.history = history;
        self.audio = audio;
        runtime.reset(&self.document);
        self.runtime = runtime;
        self.preset_tags = preset_tags;
        self.track_io = track_io;
        self.transport_runtime = transport_runtime;
        self.note_expressions = expressions;
    }

    pub(crate) fn add_track(&mut self) -> Option<i32> {
        self.add_track_row(json!({"type": 0, "volume": 1.0, "pan": 0.0, "audioClips": []}))
            .ok()
    }

    pub(crate) fn add_track_row(&mut self, row: Value) -> Result<i32, NotaResult> {
        let id = self.next_track_id;
        let mut next = id.checked_add(1).ok_or(NotaResult::Unknown)?;
        if next == MASTER_TRACK_ID {
            next += 1;
        }
        if !row.is_object()
            || row["audioClips"]
                .as_array()
                .is_some_and(|clips| !clips.is_empty())
        {
            return Err(NotaResult::InvalidArg);
        }
        self.tracks
            .try_reserve(1)
            .map_err(|_| NotaResult::Unknown)?;
        let mut manifest = self.document().manifest().clone();
        manifest["tracks"]
            .as_array_mut()
            .expect("tracks are an array")
            .push(row);
        let previous = self.checkpoint();
        self.replace_manifest(manifest)?;
        self.next_track_id = next;
        self.tracks.push(Track {
            id,
            structural_revision: self.revision,
            ..Track::default()
        });
        self.record(previous);
        Ok(id)
    }

    pub(crate) fn remove_track(&mut self, id: i32) -> Result<(), NotaResult> {
        crate::tracks::remove_single(self, id)
    }

    pub(crate) fn add_audio(&mut self, id: i32, path: &Path, beat: f64) -> Option<i32> {
        let index = self.track_index(id)?;
        if !beat.is_finite() || beat < 0.0 {
            return None;
        }
        self.edit_with_sample(path, |manifest, sample| {
            let clip_field = &mut manifest["tracks"][index]["audioClips"];
            if clip_field.is_null() {
                *clip_field = json!([]);
            }
            let clips = clip_field.as_array_mut().ok_or(NotaResult::InvalidArg)?;
            let clip = i32::try_from(clips.len()).map_err(|_| NotaResult::InvalidArg)?;
            let name = sample.path.to_str().ok_or(NotaResult::InvalidArg)?;
            clips.push(json!({"sample": name, "startBeat": beat, "active": true}));
            Ok(clip)
        })
        .ok()
    }

    pub(crate) fn edit_with_sample<T>(
        &mut self,
        path: &Path,
        edit: impl FnOnce(&mut Value, &SampleAsset) -> Result<T, NotaResult>,
    ) -> Result<T, NotaResult> {
        self.edit_with_sample_document(path, |document, sample| {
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
        edit: impl FnOnce(&ProjectDocument, &SampleAsset) -> Result<(ProjectDocument, T), NotaResult>,
    ) -> Result<T, NotaResult> {
        let pending = self.sample_candidate(path)?;
        let result = self.edit_document(true, |existing| {
            let document = Self::grant_sample(existing, &pending.asset.path)?;
            edit(&document, &pending.asset)
        })?;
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
        let mut next = self.next_sample_id;
        for (index, (audio, channels)) in audio.enumerate() {
            let path = root.path().join(format!("sample-{index}.wav"));
            audio
                .write_wav_with_channels(&path, channels)
                .map_err(|_| NotaResult::Unknown)?;
            let path = fs::canonicalize(path).map_err(|_| NotaResult::Unknown)?;
            document = Self::grant_sample(&document, &path)?;
            assets.push(Arc::new(SampleAsset {
                id: next,
                path,
                audio: Arc::new(audio.clone()),
                channels,
            }));
            next = next.checked_add(1).ok_or(NotaResult::Unknown)?;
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
        self.next_sample_id = next;
        self.generated_samples.push(root);
        Ok(result)
    }

    pub(crate) fn add_track_with_sample(
        &mut self,
        path: &Path,
        make_row: impl FnOnce(&SampleAsset) -> Result<Value, NotaResult>,
    ) -> Result<i32, NotaResult> {
        let pending = self.sample_candidate(path)?;
        let row = make_row(&pending.asset)?;
        let (_, ids) = self.edit_tracks(true, |existing, ids| {
            let document = Self::grant_sample(existing, &pending.asset.path)?;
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
        path: &Path,
    ) -> Result<ProjectDocument, NotaResult> {
        let root = path.parent().ok_or(NotaResult::InvalidArg)?;
        document
            .with_sample_file(root, path)
            .map_err(|_| NotaResult::InvalidArg)
    }

    fn sample_candidate(&mut self, path: &Path) -> Result<PendingSample, NotaResult> {
        let path = fs::canonicalize(path).map_err(|_| NotaResult::InvalidArg)?;
        if path.to_str().is_none() {
            return Err(NotaResult::InvalidArg);
        }
        let fresh = !self.samples.contains_key(&path);
        let asset = if let Some(asset) = self.samples.get(&path) {
            Arc::clone(asset)
        } else {
            let (audio, channels) =
                Audio::read_with_channels(&path).map_err(|_| NotaResult::InvalidArg)?;
            Arc::new(SampleAsset {
                id: self.next_sample_id,
                path: path.clone(),
                audio: Arc::new(audio),
                channels,
            })
        };
        let next = if fresh {
            self.samples
                .try_reserve(1)
                .map_err(|_| NotaResult::Unknown)?;
            self.next_sample_id
                .checked_add(1)
                .ok_or(NotaResult::Unknown)?
        } else {
            self.next_sample_id
        };
        Ok(PendingSample {
            asset,
            allocated: fresh,
            next,
        })
    }

    fn commit_sample(&mut self, pending: PendingSample) {
        if pending.allocated {
            self.samples
                .insert(pending.asset.path.clone(), pending.asset);
            self.next_sample_id = pending.next;
        }
    }

    pub(crate) fn sample(&self, id: i64) -> Option<&SampleAsset> {
        self.samples
            .values()
            .find(|sample| sample.id == id)
            .map(Arc::as_ref)
    }

    pub(crate) fn sample_by_path(&self, path: &Path) -> Option<&SampleAsset> {
        self.samples.get(path).map(Arc::as_ref)
    }

    pub(crate) fn allocate_take_id(&mut self) -> Result<i32, NotaResult> {
        let id = self.next_take_id;
        self.next_take_id = id.checked_add(1).ok_or(NotaResult::Unknown)?;
        Ok(id)
    }

    pub(crate) fn allocate_modulator_id(&mut self, track: i32) -> Result<i32, NotaResult> {
        if track != MASTER_TRACK_ID && self.track_index(track).is_none() {
            return Err(NotaResult::InvalidArg);
        }
        let next = self.next_modulator_ids.entry(track).or_insert(1);
        let id = *next;
        *next = next.checked_add(1).ok_or(NotaResult::Unknown)?;
        Ok(id)
    }

    pub(crate) fn track_count(&self) -> i32 {
        self.tracks.len() as i32
    }

    pub(crate) fn track_info(&self, index: usize) -> Option<NotaTrackInfo> {
        let id = self.track_id(index)?;
        let fields = &self.document.manifest()["tracks"][index];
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
            volume: fields["volume"].as_f64().unwrap_or(1.0) as f32,
            pan: fields["pan"].as_f64().unwrap_or(0.0) as f32,
            group_id: fields["groupId"]
                .as_u64()
                .and_then(|index| usize::try_from(index).ok())
                .and_then(|index| self.track_id(index))
                .unwrap_or(-1),
        })
    }

    pub(crate) fn clip_info(&self, id: i32, clip: usize) -> Option<NotaClipInfo> {
        let index = self.track_index(id)?;
        let fields = &self.document.manifest()["tracks"][index]["audioClips"][clip];
        let start_beat = fields["startBeat"].as_f64()?;
        let sample = self.sample_by_path(Path::new(fields["sample"].as_str()?))?;
        let offset = fields["sourceOffsetFrames"]
            .as_f64()
            .unwrap_or(0.0)
            .max(0.0);
        let available = (sample.audio.frames.len() as f64 - offset).max(0.0);
        let length = fields["lengthFrames"]
            .as_i64()
            .filter(|&frames| frames > 0)
            .map_or(available, |frames| available.min(frames as f64));
        let seconds = length / f64::from(sample.audio.sample_rate);
        Some(NotaClipInfo {
            start_beat,
            length_beats: self.beat_at_seconds(self.seconds_at_beat(start_beat) + seconds)
                - start_beat,
            kind: 0,
            active: i32::from(fields["active"].as_bool().unwrap_or(true)),
        })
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
        if matches!(
            field,
            "volume" | "pan" | "mute" | "solo" | "sends" | "armed" | "cue"
        ) {
            self.edit_live_manifest(edit)
        } else {
            self.edit_manifest(edit)
        }
    }

    pub(crate) fn track_index(&self, id: i32) -> Option<usize> {
        self.tracks.iter().position(|track| track.id == id)
    }

    pub(crate) fn track_id(&self, index: usize) -> Option<i32> {
        self.tracks.get(index).map(|track| track.id)
    }

    pub(crate) fn document(&self) -> &ProjectDocument {
        &self.document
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

    fn update_manifest<T>(
        &mut self,
        checkpoint: bool,
        edit: impl FnOnce(&mut Value) -> Result<T, NotaResult>,
    ) -> Result<T, NotaResult> {
        let mut manifest = self.document().manifest().clone();
        let value = edit(&mut manifest)?;
        if manifest != *self.document().manifest() {
            self.edit_document(checkpoint, |document| {
                Ok((
                    document
                        .with_manifest(manifest)
                        .map_err(|_| NotaResult::InvalidArg)?,
                    (),
                ))
            })?;
        }
        Ok(value)
    }

    pub(crate) fn edit_document<T>(
        &mut self,
        checkpoint: bool,
        edit: impl FnOnce(&ProjectDocument) -> Result<(ProjectDocument, T), NotaResult>,
    ) -> Result<T, NotaResult> {
        let (document, result) = edit(&self.document)?;
        let new = &document.manifest()["tracks"];
        if new.as_array().map(Vec::len) != Some(self.tracks.len()) {
            return Err(NotaResult::InvalidArg);
        }
        let changed = if checkpoint {
            let old = &self.document.manifest()["tracks"];
            (0..self.tracks.len())
                .filter(|&index| old[index] != new[index])
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        let previous = checkpoint.then(|| self.checkpoint()).flatten();
        self.commit_document(document)?;
        if checkpoint {
            for index in changed {
                self.tracks[index].structural_revision = self.revision;
            }
        }
        self.record(previous);
        Ok(result)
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
        let mut tracks = Vec::with_capacity(order.len());
        for (row, id) in rows.iter().zip(order) {
            if let Some(id) = id {
                if !used.insert(id) {
                    return Err(NotaResult::InvalidArg);
                }
                let index = self.track_index(id).ok_or(NotaResult::InvalidArg)?;
                let mut track = self.tracks[index].clone();
                if checkpoint && row != &self.document.manifest()["tracks"][index] {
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
        let ids = tracks.iter().map(|track| track.id).collect();
        let previous = checkpoint.then(|| self.checkpoint()).flatten();
        self.commit_document(document)?;
        self.next_track_id = next;
        self.tracks = tracks;
        self.record(previous);
        Ok((result, ids))
    }

    pub(crate) fn invalidate_renderer(&mut self) {
        self.renderer = None;
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot {
            document: self.document.clone(),
            tracks: self.tracks.clone(),
            structural: true,
            mix: MixValues::new(),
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
        self.mix_gestures
            .insert(id, (self.history.edit_count(), before));
        Some(id)
    }

    pub(crate) fn end_mix(&mut self, id: i32) {
        let Some((edit_count, mut before)) = self.mix_gestures.remove(&id) else {
            return;
        };
        before.retain(|&key, value| self.mix_value(key).is_some_and(|current| current != *value));
        if before.is_empty() {
            return;
        }
        let mut snapshot = self.snapshot();
        snapshot.structural = false;
        snapshot.mix = before;
        let recent_edit = edit_count != self.history.edit_count();
        self.history.record_mix(
            snapshot,
            |previous, new| {
                for (key, value) in new.mix {
                    previous.mix.entry(key).or_insert(value);
                }
            },
            recent_edit,
        );
    }

    fn mix_value(&self, key: MixKey) -> Option<f64> {
        key.read(self.document.manifest(), |id| self.track_index(id))
    }

    fn inverse_snapshot(&self, target: &Snapshot) -> Snapshot {
        let mut inverse = self.snapshot();
        inverse.structural = target.structural;
        inverse.mix = target
            .mix
            .keys()
            .filter_map(|&key| self.mix_value(key).map(|value| (key, value)))
            .collect();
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

    fn record(&mut self, previous: Option<Snapshot>) {
        if let Some(previous) = previous {
            self.history.record(previous);
        }
    }

    fn restore(&mut self, mut snapshot: Snapshot) -> Result<(), NotaResult> {
        if !snapshot.structural {
            let ids = self.tracks.iter().map(|track| track.id).collect::<Vec<_>>();
            return self.edit_live_manifest(|manifest| {
                for (key, value) in snapshot.mix {
                    key.write(
                        manifest,
                        |id| ids.iter().position(|&candidate| candidate == id),
                        value,
                    );
                }
                Ok(())
            });
        }
        let mut manifest = snapshot.document.manifest().clone();
        let live = self.document.manifest();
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
            let Some(current) = self.track_index(track.id) else {
                continue;
            };
            if track.structural_revision == self.tracks[current].structural_revision {
                manifest["tracks"][index] = live["tracks"][current].clone();
                track.mute_before_solo = self.tracks[current].mute_before_solo;
            }
        }
        for (key, value) in snapshot.mix {
            key.write(
                &mut manifest,
                |id| snapshot.tracks.iter().position(|track| track.id == id),
                value,
            );
        }
        let document = snapshot
            .document
            .with_manifest(manifest)
            .map_err(|_| NotaResult::InvalidArg)?;
        self.commit_document(document)?;
        self.tracks = snapshot.tracks;
        Ok(())
    }

    pub(crate) fn undo(&mut self) -> Result<(), NotaResult> {
        let target = self
            .history
            .undo_target()
            .cloned()
            .ok_or(NotaResult::Unknown)?;
        let current = self.inverse_snapshot(&target);
        self.restore(target)?;
        self.history.finish_undo(current);
        Ok(())
    }

    pub(crate) fn redo(&mut self) -> Result<(), NotaResult> {
        let target = self
            .history
            .redo_target()
            .cloned()
            .ok_or(NotaResult::Unknown)?;
        let current = self.inverse_snapshot(&target);
        self.restore(target)?;
        self.history.finish_redo(current);
        Ok(())
    }

    pub(crate) fn cancel_group(&mut self) -> bool {
        let Some(target) = self.history.cancel_target().cloned() else {
            return false;
        };
        if self.restore(target).is_err() {
            return false;
        }
        self.history.finish_cancel();
        true
    }

    fn replace_manifest(&mut self, manifest: Value) -> Result<(), NotaResult> {
        let document = self
            .document
            .with_manifest(manifest)
            .map_err(|_| NotaResult::InvalidArg)?;
        self.commit_document(document)
    }

    fn commit_document(&mut self, document: ProjectDocument) -> Result<(), NotaResult> {
        let revision = self.revision.checked_add(1).ok_or(NotaResult::Unknown)?;
        let old = self.document.manifest();
        let new = document.manifest();
        let sections_changed = old["sections"] != new["sections"];
        let meter_changed = old["transport"]["meterMarkers"] != new["transport"]["meterMarkers"]
            || old["transport"]["timeSigNumerator"] != new["transport"]["timeSigNumerator"]
            || old["transport"]["timeSigDenominator"] != new["transport"]["timeSigDenominator"];
        let tempo_changed = old["transport"]["bpm"] != new["transport"]["bpm"]
            || old["master"]["automation"] != new["master"]["automation"];
        let tempo_change = if tempo_changed {
            let tempo = TempoMap::from_manifest(new).map_err(|_| NotaResult::InvalidArg)?;
            let frame = beat_frame(&tempo, self.position(), self.rate)?;
            Some((tempo, frame))
        } else {
            None
        };
        self.runtime.publish(&document)?;
        if let Some((tempo, frame)) = tempo_change {
            self.tempo = tempo;
            self.frame = frame;
            self.transport_runtime.discontinuity();
        }
        self.document = document;
        self.revision = revision;
        self.renderer = None;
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

    pub(crate) fn set_playing(&mut self, playing: bool) {
        if self.playing != playing || !playing {
            self.transport_runtime.playing_changed();
        }
        self.runtime.set_playing(playing);
        self.playing = playing;
        if !playing {
            self.meters.clear();
        }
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
        self.tempo.bpm_at(self.position())
    }

    pub(crate) fn tempo_automated(&self) -> bool {
        self.tempo.has_tempo_lane()
    }

    pub(crate) fn set_bpm(&mut self, bpm: f64) -> Result<(), NotaResult> {
        if self.tempo_automated() || !(1.0..=999.0).contains(&bpm) {
            return Err(NotaResult::InvalidArg);
        }
        self.edit_live_manifest(|manifest| {
            manifest["transport"]["bpm"] = json!(bpm);
            Ok(())
        })
    }

    pub(crate) fn position(&self) -> f64 {
        if let Some((frame, rate)) = self.runtime.position() {
            return self.tempo.frame_to_beat(frame, rate);
        }
        self.tempo.frame_to_beat(self.frame, self.rate)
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

    pub(crate) fn seek(&mut self, beat: f64) -> Result<(), NotaResult> {
        if !beat.is_finite() {
            return Err(NotaResult::InvalidArg);
        }
        let frame = beat_frame(&self.tempo, beat.max(0.0), self.rate)?;
        if let Some(renderer) = self.renderer.as_mut() {
            renderer.seek(frame);
        }
        self.frame = frame;
        self.runtime.seek(beat.max(0.0), &self.tempo);
        self.transport_runtime.discontinuity();
        Ok(())
    }

    pub(crate) fn set_mode(&mut self, offline: bool, rate: Option<u32>) -> Result<(), NotaResult> {
        if let Some(rate) = rate {
            self.change_rate(rate)?;
        }
        self.offline_mode = offline;
        Ok(())
    }

    fn change_rate(&mut self, rate: u32) -> Result<(), NotaResult> {
        if rate != self.rate {
            let frame = beat_frame(&self.tempo, self.position(), rate)?;
            self.rate = rate;
            self.frame = frame;
            self.renderer = None;
            self.transport_runtime.discontinuity();
        }
        Ok(())
    }

    pub(crate) fn sample_rate(&self) -> u32 {
        self.rate
    }

    pub(crate) fn frame(&self) -> u64 {
        self.frame
    }

    fn ensure_renderer(&mut self) -> Result<(), NotaResult> {
        if self.renderer.is_none() {
            let mut renderer = if self.freeze.has_frozen() {
                self.freeze
                    .prepare_renderer(&self.document, self.rate, |id| self.track_index(id))
            } else {
                Renderer::prepare_with_custom(&self.document, self.rate, &self.custom.programs)
            }
            .map_err(|_| NotaResult::InvalidArg)?;
            renderer.seek(self.frame);
            self.renderer = Some(renderer);
        }
        Ok(())
    }

    pub(crate) fn session_renderer(&mut self) -> Result<&mut Renderer, NotaResult> {
        self.ensure_renderer()?;
        Ok(self.renderer.as_mut().expect("prepared renderer"))
    }

    pub(crate) fn cached_renderer(&self) -> Option<&Renderer> {
        self.renderer.as_ref()
    }

    pub(crate) fn route_live_midi(
        &mut self,
        events: &[ndms_engine::LiveMidiEvent],
    ) -> Result<(), NotaResult> {
        if let Some(result) = self.runtime.route_live_midi(events) {
            return result;
        }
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

    pub(crate) fn render(
        &mut self,
        out: &mut [[f32; 2]],
        cue: Option<&mut [[f32; 2]]>,
        rate: Option<u32>,
    ) -> Result<(), NotaResult> {
        if let Some(rate) = rate {
            self.change_rate(rate)?;
        }
        crate::transport::render(self, out, cue)
    }

    pub(crate) fn render_arrangement(
        &mut self,
        out: &mut [[f32; 2]],
        cue: Option<&mut [[f32; 2]]>,
    ) -> Result<(), NotaResult> {
        if !self.playing {
            if let Some(renderer) = self
                .renderer
                .as_mut()
                .filter(|renderer| renderer.has_live_preview())
            {
                renderer.process_live_preview(out, cue);
                return Ok(());
            }
            out.fill([0.0; 2]);
            if let Some(cue) = cue {
                cue.fill([0.0; 2]);
            }
            return Ok(());
        }
        self.ensure_renderer()?;
        let capture_track = if cue.is_none() {
            self.freeze
                .capture_track()
                .and_then(|id| self.track_index(id))
        } else {
            None
        };
        let mut session_changes = Vec::new();
        let renderer = self.renderer.as_mut().expect("prepared renderer");
        if let Some(track) = capture_track {
            self.freeze
                .process_capture(renderer, track, out)
                .map_err(|_| NotaResult::Unknown)?;
        } else {
            self.meters
                .render(renderer, out, cue, self.tracks.len(), |change| {
                    session_changes.push(change);
                })?;
        }
        if renderer.faulted() {
            return Err(NotaResult::Unknown);
        }
        self.frame = renderer.position();
        for change in &session_changes {
            crate::recording::session_transition(self, change);
        }
        Ok(())
    }
}

fn beat_frame(tempo: &TempoMap, beat: f64, rate: u32) -> Result<u64, NotaResult> {
    let frame = tempo.sample_at(beat, rate);
    if !frame.is_finite() || frame >= u64::MAX as f64 {
        return Err(NotaResult::InvalidArg);
    }
    Ok(tempo.beat_to_frame(beat, rate))
}

#[cfg(test)]
mod tests {
    use super::*;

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
