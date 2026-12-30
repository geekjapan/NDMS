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

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct RateKey(u64);

impl RateKey {
    fn new(rate: f64) -> Self {
        Self(rate.to_bits())
    }
}

#[derive(Default)]
struct State {
    deferred: bool,
    graphs: BTreeMap<RateKey, Entries>,
    cursor: Option<Cursor>,
    job: Option<Job>,
    /// Clips that stay silent. The others are still built.
    failures: Vec<WarpCache>,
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
    rate: RateKey,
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
    rate: RateKey,
    entries: Entries,
    deferred: bool,
    activation: Option<WarpActivation>,
}

impl WarpBuild {
    pub(crate) fn provider(&self, rate: impl Into<f64>) -> Provider {
        Provider {
            owner: self.clone(),
            rate: RateKey::new(rate.into()),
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

    fn remaining(&self, rate: f64) -> i64 {
        self.0
            .lock()
            .expect("warp build lock")
            .remaining(RateKey::new(rate))
    }

    fn step(&self, rate: f64, max_frames: i32) -> Result<i64, ClipError> {
        let rate = RateKey::new(rate);
        let mut state = self.0.lock().expect("warp build lock");
        state.job = None;
        state.cancel_stale();
        let mut budget = max_frames.max(CHUNK as i32) as usize;
        while budget > 0 {
            if state.cursor.is_none() {
                let Some((target, request)) = state.next(rate) else {
                    break;
                };
                match request.start() {
                    Ok(work) => state.cursor = Some(Cursor { target, work }),
                    Err(ClipError::Storage(_)) => {
                        state.failures.push(target.cache);
                        continue;
                    }
                    Err(error) => return Err(error),
                }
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

    fn poll(&self, rate: f64) -> Result<i64, ClipError> {
        let rate = RateKey::new(rate);
        let mut state = self.0.lock().expect("warp build lock");
        state.cursor = None;
        state.cancel_stale();
        if let Some(job) = state.job.take() {
            match job.outcome.try_recv() {
                Ok(Ok(pcm)) => state.publish(job.target.clone(), pcm),
                Ok(Err(ClipError::Storage(_))) => state.failures.push(job.target.cache.clone()),
                Ok(Err(error)) => {
                    state.failures.push(job.target.cache.clone());
                    return Err(error);
                }
                Err(TryRecvError::Empty) => {
                    state.job = Some(job);
                    return Ok(state.remaining(rate).max(1));
                }
                Err(TryRecvError::Disconnected) => {
                    state.failures.push(job.target.cache.clone());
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
    fn failed(&self, entry: &Entry) -> bool {
        self.failures
            .iter()
            .any(|cache| cache.same_slot(&entry.cache))
    }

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

    fn next(&self, rate: RateKey) -> Option<(Target, WarpRequest)> {
        let (&id, entry) = self.graphs.get(&rate)?.iter().find(|(_, entry)| {
            !entry.cache.ready() && entry.held.is_none() && !self.failed(entry)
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

    fn remaining(&self, rate: RateKey) -> i64 {
        let Some(entries) = self.graphs.get(&rate) else {
            return 0;
        };
        let pending = entries
            .values()
            .filter(|entry| !entry.cache.ready() && !self.failed(entry))
            .fold(0_u64, |sum, entry| {
                sum.saturating_add(if entry.held.is_some() {
                    1
                } else {
                    entry.request.frames()
                })
            });
        if pending == 0 && entries.values().any(|entry| self.failed(entry)) {
            return -1;
        }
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

    fn publish_held(&mut self, rate: RateKey) {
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
            match request.clone().start().and_then(WarpWork::complete) {
                Ok(pcm) => cache.install(pcm),
                // The clip stays silent and the song plays. The remaining count reports it.
                Err(ClipError::Storage(_)) => {
                    let mut state = self.owner.0.lock().expect("warp build lock");
                    state.failures.push(cache.clone());
                }
                Err(error) => return Err(error),
            }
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
        let current =
            |failed: &WarpCache| (self.entries.values()).any(|entry| entry.cache.same_slot(failed));
        state.failures.retain(current);
        state.graphs.insert(self.rate, self.entries);
        state.cancel_stale();
    }
}

fn failure(message: &str) -> ClipError {
    ClipError::Invalid(message.into())
}

/// Schedule warp geometry without requiring an open device or preparing unrelated devices.
fn schedule(engine: &Engine) -> Result<f64, NotaResult> {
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
    rate: f64,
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

#[test]
fn a_clip_without_room_for_its_stretch_leaves_the_others_playing() {
    use std::time::{Duration, Instant};

    let audio = Arc::new(ndms_media::Audio {
        frames: vec![[0.25, -0.5]; 48_000],
        sample_rate: 48_000,
    });
    let clock = ClipTempo::prepare(&TempoMap::constant(60.).unwrap()).unwrap();
    for deferred in [false, true] {
        let build = WarpBuild::default();
        build.set_deferred(deferred);
        let mut provider = build.provider(48_000.);
        // The first clip needs more memory than any address space has.
        let clips = [1e11, 1.0].map(|beats| {
            let metadata = serde_json::json!({
                "warpEnabled": 1, "warpMode": 3,
                "warpMarkers": [{"src": 0, "beat": 0.0}, {"src": 48_000, "beat": beats}]
            });
            let id = WarpClipId::Arrangement {
                track: 0,
                clip: usize::from(beats == 1.0),
            };
            Clip::prepare_with_warp(
                &metadata,
                Arc::clone(&audio),
                2,
                48_000.,
                &clock,
                true,
                &mut |request| provider.cache(id, Path::new("tone.wav"), request),
            )
            .unwrap()
        });
        provider.commit();
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let remaining = build.poll(48_000.).unwrap();
            if remaining <= 0 {
                assert_eq!(remaining, -1);
                break;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(1));
        }
        let [silent, plays] = clips.map(|clip| {
            let mut output = vec![[0.0; 2]; 24_000];
            clip.mix(&mut output, 0..24_000);
            output.iter().all(|frame| *frame == [0.0; 2])
        });
        assert!(silent && !plays, "deferred: {deferred}");
    }
}

#[test]
fn warp_build_keeps_fractional_rate_geometry_and_drops_stale_work() {
    use std::time::{Duration, Instant};

    let build = WarpBuild::default();
    let tone = [0.25, -0.5];
    let mut frames = vec![tone; 44_100];
    frames[22_050] = [0.5, -0.25];
    let audio = Arc::new(ndms_media::Audio {
        frames,
        sample_rate: 44_100,
    });
    let clock = ClipTempo::prepare(&TempoMap::constant(120.).unwrap()).unwrap();
    let metadata = serde_json::json!({
        "startBeat": 4.0,
        "warpEnabled": 1,
        "warpMode": 5,
        "warpMarkers": [{"src": 0, "beat": 0.0}, {"src": 44100, "beat": 4.0}]
    });
    let prepare = |rate: f64| {
        let mut provider = build.provider(rate);
        let id = WarpClipId::Arrangement { track: 0, clip: 0 };
        let clip = Clip::prepare_with_warp(
            &metadata,
            Arc::clone(&audio),
            2,
            rate,
            &clock,
            true,
            &mut |request| provider.cache(id, Path::new("tone.wav"), request),
        )
        .unwrap();
        provider.commit();
        clip
    };
    let boundary = |clip: &Clip| {
        let mut output = [[0.; 2]; 3];
        clip.mix(&mut output, 96_000..96_003);
        output
    };

    let whole = prepare(48_000.);
    assert_eq!(build.remaining(48_000.), 0);
    assert_eq!(boundary(&whole), [tone; 3]);

    build.set_deferred(true);
    let fractional_rate = 48_000.5;
    let fractional = prepare(fractional_rate);
    assert_eq!(boundary(&fractional), [[0.; 2]; 3]);
    assert_eq!(build.remaining(fractional_rate), 96_001);
    assert_eq!(build.remaining(48_000.), 0);
    assert_eq!(build.remaining(48_001.), 0);
    let partial = 96_001 - CHUNK as i64;
    assert_eq!(build.step(fractional_rate, CHUNK as i32).unwrap(), partial);
    let _ = prepare(fractional_rate);
    assert_eq!(build.remaining(fractional_rate), partial);

    let upper = prepare(48_001.);
    assert_eq!(build.remaining(48_001.), 96_002);
    assert!(build.poll(48_001.).unwrap() > 0);
    let rebuilt = prepare(fractional_rate);
    assert_eq!(build.remaining(fractional_rate), 96_001);
    let deadline = Instant::now() + Duration::from_secs(5);
    while build.poll(fractional_rate).unwrap() > 0 {
        assert!(Instant::now() < deadline, "fractional warp build timed out");
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(boundary(&upper), [[0.; 2]; 3]);
    assert_eq!(boundary(&fractional), [[0.; 2]; 3]);
    assert_eq!(boundary(&rebuilt), [[0.; 2], tone, tone]);
    let source = 44_100.0_f64 * 48_000.0 / 96_001.0;
    let mut middle = [[0.; 2]];
    rebuilt.mix(&mut middle, 144_001..144_002);
    assert_eq!(
        middle[0],
        tone.map(|sample| (f64::from(sample) + 0.25 * source.fract()) as f32)
    );

    let low = prepare(0.5);
    assert_eq!(build.remaining(0.5), 1);
    assert_eq!(build.step(0.5, 1).unwrap(), 0);
    let mut output = [[0.; 2]; 3];
    low.mix(&mut output, 0..3);
    assert_eq!(output, [[0.; 2], tone, [0.; 2]]);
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
