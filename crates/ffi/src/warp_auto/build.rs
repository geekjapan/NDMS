// SPDX-License-Identifier: AGPL-3.0-only
// Incremental cache construction follows Nota ClipWarpOps.cpp at ea4778c2.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, Receiver, TryRecvError},
    },
};

use ndms_engine::{
    WarpCacheProvider, WarpClipId,
    warp_preparation::{
        Clip, ClipError, ClipTempo, WarpActivation, WarpCache, WarpPcm, WarpRequest, WarpWork,
    },
};
use ndms_transport::TempoMap;
use serde_json::Value;

use crate::{
    NotaEngine, NotaResult, access,
    state::{Engine, SampleStorage},
};

const CHUNK: usize = 16_384;

#[derive(Clone, Default)]
pub(crate) struct WarpBuild(Arc<Mutex<State>>);

#[derive(Default)]
struct State {
    deferred: bool,
    graphs: BTreeMap<u32, Entries>,
    cursor: Option<Cursor>,
    job: Option<Job>,
    failure: Option<WarpCache>,
}

type Entries = BTreeMap<WarpClipId, Entry>;

struct Entry {
    path: PathBuf,
    request: WarpRequest,
    cache: WarpCache,
    activation: Option<WarpActivation>,
    held: Option<Arc<WarpPcm>>,
}

struct Target {
    rate: u32,
    id: WarpClipId,
    cache: WarpCache,
}

struct Cursor {
    target: Target,
    work: WarpWork,
}

struct Job {
    target: Target,
    outcome: Receiver<Result<Arc<WarpPcm>, ClipError>>,
    progress: Arc<AtomicU64>,
    cancelled: Arc<AtomicBool>,
}

impl Drop for Job {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

pub(crate) struct Provider {
    owner: WarpBuild,
    rate: u32,
    entries: Entries,
    deferred: bool,
    activation: Option<WarpActivation>,
}

impl WarpBuild {
    pub(crate) fn provider(&self, rate: u32) -> Provider {
        Provider {
            owner: self.clone(),
            rate,
            entries: BTreeMap::new(),
            deferred: self.0.lock().expect("warp build lock").deferred,
            activation: None,
        }
    }

    pub(crate) fn is_deferred(&self) -> bool {
        self.0.lock().expect("warp build lock").deferred
    }

    fn set_deferred(&self, enabled: bool) {
        self.0.lock().expect("warp build lock").deferred = enabled;
    }

    fn remaining(&self, rate: u32) -> i64 {
        self.0.lock().expect("warp build lock").remaining(rate)
    }

    fn step(&self, rate: u32, max_frames: i32) -> Result<i64, ClipError> {
        let mut state = self.0.lock().expect("warp build lock");
        state.job = None;
        state.cancel_stale();
        let mut budget = max_frames.max(CHUNK as i32) as usize;
        while budget > 0 {
            if state.cursor.is_none() {
                let Some((target, request)) = state.next(rate) else {
                    break;
                };
                state.cursor = Some(Cursor {
                    target,
                    work: request.start()?,
                });
            }
            let mut cursor = state.cursor.take().expect("active cursor");
            let count = budget.min(cursor.work.remaining() as usize);
            cursor.work.step(count)?;
            budget -= count;
            if cursor.work.remaining() == 0 {
                let complete = cursor.work.finish().expect("finished cache");
                state.publish(cursor.target, complete);
            } else {
                state.cursor = Some(cursor);
            }
        }
        state.publish_held(rate);
        Ok(state.remaining(rate))
    }

    fn poll(&self, rate: u32) -> Result<i64, ClipError> {
        let mut state = self.0.lock().expect("warp build lock");
        state.cursor = None;
        state.cancel_stale();
        if let Some(job) = state.job.take() {
            match job.outcome.try_recv() {
                Ok(Ok(pcm)) => state.publish(job.target.clone(), pcm),
                Ok(Err(error)) => {
                    state.failure = Some(job.target.cache.clone());
                    return Err(error);
                }
                Err(TryRecvError::Empty) => {
                    state.job = Some(job);
                    return Ok(state.remaining(rate).max(1));
                }
                Err(TryRecvError::Disconnected) => {
                    state.failure = Some(job.target.cache.clone());
                    return Err(failure("warp worker ended before its result was delivered"));
                }
            }
        }
        state.publish_held(rate);
        let Some((target, request)) = state.next(rate) else {
            return Ok(state.remaining(rate));
        };

        let (sender, outcome) = mpsc::sync_channel(1);
        let progress = Arc::new(AtomicU64::new(0));
        let cancelled = Arc::new(AtomicBool::new(false));
        let worker_progress = Arc::clone(&progress);
        let worker_cancelled = Arc::clone(&cancelled);
        std::thread::Builder::new()
            .name("ndms-warp-build".into())
            .spawn(move || {
                let result = (|| {
                    let frames = request.frames();
                    let mut work = request.start()?;
                    while work.remaining() != 0 {
                        if worker_cancelled.load(Ordering::Relaxed) {
                            return Err(failure("warp build cancelled"));
                        }
                        work.step(CHUNK)?;
                        // Keep one pending frame visible until the completed cache is installed.
                        worker_progress.store(
                            (frames - work.remaining()).min(frames.saturating_sub(1)),
                            Ordering::Relaxed,
                        );
                    }
                    work.finish()
                        .ok_or_else(|| failure("missing completed warp cache"))
                })();
                let _ = sender.send(result);
            })
            .map_err(|_| failure("unable to start warp worker"))?;
        state.job = Some(Job {
            target,
            outcome,
            progress,
            cancelled,
        });
        Ok(state.remaining(rate).max(1))
    }
}

impl Clone for Target {
    fn clone(&self) -> Self {
        Self {
            rate: self.rate,
            id: self.id,
            cache: self.cache.clone(),
        }
    }
}

impl State {
    fn valid(&self, target: &Target) -> bool {
        self.graphs
            .get(&target.rate)
            .and_then(|entries| entries.get(&target.id))
            .is_some_and(|entry| entry.cache.same_slot(&target.cache))
    }

    fn cancel_stale(&mut self) {
        if self
            .cursor
            .as_ref()
            .is_some_and(|cursor| !self.valid(&cursor.target))
        {
            self.cursor = None;
        }
        if self
            .job
            .as_ref()
            .is_some_and(|job| !self.valid(&job.target))
        {
            self.job = None;
        }
    }

    fn next(&self, rate: u32) -> Option<(Target, WarpRequest)> {
        let (&id, entry) = self.graphs.get(&rate)?.iter().find(|(_, entry)| {
            !entry.cache.ready()
                && entry.held.is_none()
                && !self
                    .failure
                    .as_ref()
                    .is_some_and(|cache| cache.same_slot(&entry.cache))
        })?;
        Some((
            Target {
                rate,
                id,
                cache: entry.cache.clone(),
            },
            entry.request.clone(),
        ))
    }

    fn remaining(&self, rate: u32) -> i64 {
        let Some(entries) = self.graphs.get(&rate) else {
            return 0;
        };
        if entries.values().any(|entry| {
            self.failure
                .as_ref()
                .is_some_and(|cache| cache.same_slot(&entry.cache))
        }) {
            return -1;
        }
        let pending =
            entries
                .values()
                .filter(|entry| !entry.cache.ready())
                .fold(0_u64, |sum, entry| {
                    sum.saturating_add(if entry.held.is_some() {
                        1
                    } else {
                        entry.request.frames()
                    })
                });
        let progress = self
            .cursor
            .as_ref()
            .filter(|c| c.target.rate == rate && self.valid(&c.target))
            .map(|c| entries[&c.target.id].request.frames() - c.work.remaining())
            .or_else(|| {
                self.job
                    .as_ref()
                    .filter(|j| j.target.rate == rate && self.valid(&j.target))
                    .map(|j| j.progress.load(Ordering::Relaxed))
            })
            .unwrap_or(0);
        pending.saturating_sub(progress).min(i64::MAX as u64) as i64
    }

    fn publish(&mut self, target: Target, pcm: Arc<WarpPcm>) {
        let Some(entry) = self
            .graphs
            .get_mut(&target.rate)
            .and_then(|entries| entries.get_mut(&target.id))
            .filter(|entry| entry.cache.same_slot(&target.cache))
        else {
            return;
        };
        if entry.activation.is_some() && !entry.cache.ready() {
            entry.held = Some(pcm);
        } else {
            entry.cache.install(pcm);
        }
    }

    fn publish_held(&mut self, rate: u32) {
        let Some(entries) = self.graphs.get_mut(&rate) else {
            return;
        };
        if entries
            .values()
            .any(|entry| entry.activation.is_some() && !entry.cache.ready() && entry.held.is_none())
        {
            return;
        }
        for entry in entries.values_mut() {
            if let Some(pcm) = entry.held.take() {
                entry.cache.install(pcm);
            }
        }
        for entry in entries.values() {
            if let Some(activation) = &entry.activation {
                activation.publish();
            }
        }
    }
}

impl WarpCacheProvider for Provider {
    fn cache(
        &mut self,
        id: WarpClipId,
        path: &Path,
        request: WarpRequest,
    ) -> Result<Option<WarpCache>, ClipError> {
        if !self.deferred && request.requires_direct_repitch() {
            return Ok(None);
        }
        let state = self.owner.0.lock().expect("warp build lock");
        let old_entries = state.graphs.get(&self.rate);
        let same_asset =
            |entry: &Entry| entry.path == path && entry.request.same_source_pcm(&request);
        let old = old_entries
            .and_then(|entries| entries.get(&id))
            .filter(|entry| same_asset(entry));
        let matching = old
            .filter(|entry| request.matches(&entry.request))
            .or_else(|| {
                if !request.shares_source_window() {
                    return None;
                }
                self.entries
                    .values()
                    .chain(old_entries.into_iter().flat_map(|entries| entries.values()))
                    .find(|entry| request.matches(&entry.request) && same_asset(entry))
            });
        let (cache, activation, held) = match matching {
            Some(entry) => (
                entry.cache.clone(),
                entry.activation.clone(),
                entry.held.clone(),
            ),
            None => {
                let previous = old
                    .filter(|entry| entry.request.same_source_region(&request))
                    .and_then(|entry| entry.cache.current().cloned());
                let activation = old
                    .filter(|_| self.deferred && previous.is_some())
                    .and_then(|entry| {
                        if !request.same_tempo(&entry.request) {
                            Some(
                                self.activation
                                    .get_or_insert_with(WarpActivation::default)
                                    .clone(),
                            )
                        } else {
                            entry.activation.clone().filter(|_| !entry.cache.ready())
                        }
                    });
                (
                    WarpCache::new(previous, activation.clone()),
                    activation,
                    None,
                )
            }
        };
        let reuse_cache = matching.is_some();
        drop(state);
        if (request.frames() == 0 || !self.deferred) && !reuse_cache {
            let mut work = request.clone().start()?;
            work.step(usize::MAX)?;
            cache.install(
                work.finish()
                    .ok_or_else(|| failure("missing completed warp cache"))?,
            );
        }
        self.entries.insert(
            id,
            Entry {
                path: path.to_owned(),
                request,
                cache: cache.clone(),
                activation,
                held,
            },
        );
        Ok(Some(cache))
    }
}

impl Provider {
    pub(crate) fn commit(self) {
        let mut state = self.owner.0.lock().expect("warp build lock");
        state.graphs.retain(|rate, _| *rate == self.rate);
        state.graphs.insert(self.rate, self.entries);
        state.cancel_stale();
    }
}

fn failure(message: &str) -> ClipError {
    ClipError::Invalid(message.into())
}

/// Schedule warp geometry without requiring an open device or preparing unrelated devices.
fn schedule(engine: &Engine) -> Result<u32, NotaResult> {
    let document = engine.document();
    let manifest = document.manifest();
    let rate = engine.sample_rate();
    let tempo = TempoMap::from_manifest(manifest).map_err(|_| NotaResult::InvalidArg)?;
    let clock = ClipTempo::prepare(&tempo).map_err(|_| NotaResult::InvalidArg)?;
    let flat = TempoMap::constant(engine.bpm()).map_err(|_| NotaResult::InvalidArg)?;
    let slot_clock = ClipTempo::prepare(&flat).map_err(|_| NotaResult::InvalidArg)?;
    let mut provider = engine.warp_build.provider(rate);
    let track_rows = rows(&manifest["tracks"]);
    for (track, row) in track_rows.iter().enumerate() {
        if row["type"].as_i64().unwrap_or(0) != 0 {
            continue;
        }
        for (clip, metadata) in rows(&row["audioClips"]).iter().enumerate() {
            let id = WarpClipId::Arrangement { track, clip };
            schedule_clip(engine, metadata, &clock, rate, id, &mut provider)?;
        }
        for slot in rows(&row["sessionSlots"]) {
            // The timeline and graph index slots by their scene number.
            let Some(scene) = slot["scene"].as_u64().and_then(|v| usize::try_from(v).ok()) else {
                continue;
            };
            if !slot["audio"].is_object() {
                continue;
            }
            let mut metadata = slot["audio"].clone();
            metadata["startBeat"] = Value::from(0.0);
            let id = WarpClipId::Session { track, scene };
            schedule_clip(engine, &metadata, &slot_clock, rate, id, &mut provider)?;
        }
    }
    provider.commit();
    Ok(rate)
}

fn rows(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

fn schedule_clip(
    engine: &Engine,
    metadata: &Value,
    clock: &ClipTempo,
    rate: u32,
    id: WarpClipId,
    provider: &mut Provider,
) -> Result<(), NotaResult> {
    if !crate::transport::placement::warped(metadata) {
        return Ok(());
    }
    let reference = metadata["sample"].as_str().ok_or(NotaResult::InvalidArg)?;
    let doc = engine.document();
    let key = Path::new(reference);
    if let Some(source) = doc.streamed_sample(key) {
        return Clip::prepare_streamed(
            metadata,
            (Arc::clone(source), None),
            source.channels,
            rate,
            clock,
            true,
            Some(&mut |request| provider.cache(id, key, request)),
        )
        .map(|_| ())
        .map_err(|_| NotaResult::InvalidArg);
    }
    let (path, audio, channels) = if let Some((pcm, channels)) = doc.resident_sample(key) {
        (PathBuf::from(reference), pcm, channels)
    } else {
        let path = doc
            .resolve_sample(reference)
            .map_err(|_| NotaResult::InvalidArg)?;
        let sample = engine.sample_by_path(&path).ok_or(NotaResult::InvalidArg)?;
        let SampleStorage::Memory(audio) = &sample.storage else {
            return Err(NotaResult::InvalidArg);
        };
        (path, audio, sample.channels)
    };
    Clip::prepare_with_warp(
        metadata,
        Arc::clone(audio),
        channels,
        rate,
        clock,
        true,
        &mut |request| provider.cache(id, &path, request),
    )
    .map(|_| ())
    .map_err(|_| NotaResult::InvalidArg)
}

#[test]
fn deferred_build_can_finish_after_the_resident_source_was_unlinked() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("tone.wav");
    ndms_media::Audio {
        frames: vec![[0.25, 0.25]; 22_050],
        sample_rate: 44_100,
    }
    .write_wav(&path)
    .unwrap();
    let mut engine = Engine::new();
    let track = engine.add_track().unwrap();
    assert_eq!(engine.add_audio(track, &path, 0.), Some(0));
    engine
        .edit_manifest(|doc| {
            let clip = &mut doc["tracks"][0]["audioClips"][0];
            clip["warpEnabled"] = Value::from(1);
            clip["warpBeats"] = Value::from(2.0);
            clip["warpMode"] = Value::from(0);
            clip["warpMarkers"] = serde_json::json!([{"src":0,"beat":0},{"src":22050,"beat":2}]);
            Ok(())
        })
        .unwrap();
    std::fs::remove_file(path).unwrap();
    engine.warp_build.set_deferred(true);
    let rate = schedule(&engine).unwrap();
    let mut remaining = engine.warp_build.remaining(rate);
    assert!(remaining > 0);
    while remaining > 0 {
        schedule(&engine).unwrap();
        let next = engine.warp_build.step(rate, CHUNK as i32).unwrap();
        assert!(next < remaining);
        remaining = next;
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_set_defer_warp_build(engine: *mut NotaEngine, defer: i32) {
    access(engine, (), (), |engine| {
        if defer == 0 && engine.warp_build.is_deferred() {
            // Register the final authoring geometry while builds are still deferred.
            // An offline engine may not have prepared a playback graph during load.
            let _ = schedule(engine);
        }
        engine.warp_build.set_deferred(defer != 0);
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_warp_build_remaining(engine: *const NotaEngine) -> i64 {
    access(engine, 0, -1, |engine| {
        schedule(engine).map_or(-1, |rate| engine.warp_build.remaining(rate))
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_warp_build_step(engine: *mut NotaEngine, max_frames: i32) -> i64 {
    access(engine, 0, -1, |engine| {
        schedule(engine).map_or(-1, |rate| {
            engine.warp_build.step(rate, max_frames).unwrap_or(-1)
        })
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_warp_build_poll(engine: *mut NotaEngine) -> i64 {
    access(engine, 0, -1, |engine| {
        schedule(engine).map_or(-1, |rate| engine.warp_build.poll(rate).unwrap_or(-1))
    })
}
