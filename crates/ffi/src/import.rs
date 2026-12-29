// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota audio import and analysis, Copyright (c) 2026 Nota DAW Team and contributors.

mod analysis;
pub(crate) mod sf2;

use std::borrow::Cow;
use std::collections::HashMap;
use std::ffi::{CStr, c_char};
use std::fs::File;
use std::mem::{align_of, offset_of, size_of};
use std::path::Path;
use std::ptr;
use std::sync::{
    Arc, LazyLock, Mutex,
    atomic::{AtomicUsize, Ordering},
};

use ndms_import::{AudioMetadata, ImportReader, detect_tempo};
use ndms_media::{Audio, WavReader};
use ndms_project::{PreparedAudio, StreamedAudio};

use crate::{
    NotaResult, guarded,
    sample_loading::{
        DEFAULT_THRESHOLD, decoded_bytes,
        overview::{BLOCK, Overview},
    },
    state::Engine,
};
use analysis::analyze;

const MAX_FRAMES: usize = 32 * 1024 * 1024;
const EMPTY: [f32; 2] = [1.0, -1.0];

#[repr(C)]
pub struct NotaAudioImport {
    _opaque: [u8; 0],
}

#[repr(C)]
pub struct NotaAudioImportInfo {
    channels: i32,
    sample_rate: f64,
    total_frames: i64,
    decoded_frames: i64,
    done: i32,
}

#[repr(C)]
pub struct NotaSampleAnalysis {
    duration_sec: f64,
    sample_rate: f64,
    bpm: f64,
    channels: i32,
    key_tonic: i32,
    key_mode: i32,
    key_confidence: f32,
    tail_ratio: f32,
    peak_db: f32,
    rms_db: f32,
    timbre: [f32; 16],
}

const _: () = {
    if align_of::<f64>() == 8 {
        assert!(size_of::<NotaAudioImportInfo>() == 40 && align_of::<NotaAudioImportInfo>() == 8);
        assert!(offset_of!(NotaAudioImportInfo, channels) == 0);
        assert!(offset_of!(NotaAudioImportInfo, sample_rate) == 8);
        assert!(offset_of!(NotaAudioImportInfo, total_frames) == 16);
        assert!(offset_of!(NotaAudioImportInfo, decoded_frames) == 24);
        assert!(offset_of!(NotaAudioImportInfo, done) == 32);
        assert!(size_of::<NotaSampleAnalysis>() == 120 && align_of::<NotaSampleAnalysis>() == 8);
    }
    assert!(offset_of!(NotaSampleAnalysis, duration_sec) == 0);
    assert!(offset_of!(NotaSampleAnalysis, sample_rate) == 8);
    assert!(offset_of!(NotaSampleAnalysis, bpm) == 16);
    assert!(offset_of!(NotaSampleAnalysis, channels) == 24);
    assert!(offset_of!(NotaSampleAnalysis, key_tonic) == 28);
    assert!(offset_of!(NotaSampleAnalysis, key_mode) == 32);
    assert!(offset_of!(NotaSampleAnalysis, key_confidence) == 36);
    assert!(offset_of!(NotaSampleAnalysis, tail_ratio) == 40);
    assert!(offset_of!(NotaSampleAnalysis, peak_db) == 44);
    assert!(offset_of!(NotaSampleAnalysis, rms_db) == 48);
    assert!(offset_of!(NotaSampleAnalysis, timbre) == 52);
};

struct Job {
    source: Option<ImportReader>,
    disk: Option<DiskJob>,
    metadata: AudioMetadata,
    frames: Vec<[f32; 2]>,
    decoded: Option<Arc<Audio>>,
    prepared: Option<PreparedAudio>,
    total: usize,
    table: Vec<[f32; 2]>,
    seeded: bool,
    failed: bool,
}

struct DiskJob {
    source: ImportWav,
    overview: Arc<Overview>,
    decoded: usize,
}

enum ImportWav {
    Open(File),
    Staged(StreamedAudio),
}

impl ImportWav {
    fn stage(&mut self) -> Option<&StreamedAudio> {
        if let Self::Open(file) = self {
            *self = Self::Staged(StreamedAudio::stage_wav(file.try_clone().ok()?).ok()?);
        }
        self.staged()
    }

    fn staged(&self) -> Option<&StreamedAudio> {
        match self {
            Self::Open(_) => None,
            Self::Staged(staged) => Some(staged),
        }
    }
}

#[derive(Clone)]
pub(crate) enum ImportedAudio {
    Memory(PreparedAudio),
    Disk(StreamedAudio, Arc<Overview>),
}

impl ImportedAudio {
    pub(crate) fn place(
        self,
        engine: &mut Engine,
        track: i32,
        start: f64,
    ) -> Result<i32, NotaResult> {
        match self {
            Self::Memory(prepared) => {
                let stream = engine.sample_by_path(prepared.path()).map_or_else(
                    || {
                        engine
                            .sample_loading
                            .streams(prepared.audio().frames.len(), prepared.channels())
                    },
                    crate::state::SampleAsset::is_streaming,
                );
                if stream {
                    let staged = prepared.streamed().map_err(|_| NotaResult::InvalidArg)?;
                    let mut overview = Overview::default();
                    overview.push(&prepared.audio().frames);
                    engine.add_streamed_import(track, staged, Arc::new(overview), start)
                } else {
                    engine.add_prepared_audio_clip(track, prepared, start)
                }
            }
            Self::Disk(staged, overview) => {
                let source = staged.source();
                let stream = engine.sample_by_path(staged.path()).map_or_else(
                    || {
                        engine
                            .sample_loading
                            .streams(source.frames, source.channels)
                    },
                    crate::state::SampleAsset::is_streaming,
                );
                if stream {
                    engine.add_streamed_import(track, staged, overview, start)
                } else {
                    let prepared = staged.decode().map_err(|_| NotaResult::InvalidArg)?;
                    engine.add_prepared_audio_clip(track, prepared, start)
                }
            }
        }
    }
}

static NEXT_JOB: AtomicUsize = AtomicUsize::new(1);
static JOBS: LazyLock<Mutex<HashMap<usize, Arc<Mutex<Job>>>>> = LazyLock::new(Mutex::default);

impl Job {
    fn open(path: &Path) -> Option<Self> {
        if let Ok(file) = File::open(path)
            && let Ok(copy) = file.try_clone()
            && let Ok(wav) = WavReader::open(copy)
            && decoded_bytes(wav.len(), wav.source_channels()) > DEFAULT_THRESHOLD as u64
        {
            let total = wav.len();
            if total > MAX_FRAMES {
                return None;
            }
            let metadata = AudioMetadata {
                format: ndms_import::InputFormat::Wav,
                delay_frames: None,
                padding_frames: None,
                frames: Some(total as u64),
                sample_rate: wav.sample_rate(),
                channels: wav.channels(),
                source_channels: wav.source_channels(),
            };
            return Some(Self {
                source: None,
                disk: Some(DiskJob {
                    source: ImportWav::Open(file),
                    overview: Arc::default(),
                    decoded: 0,
                }),
                metadata,
                frames: Vec::new(),
                decoded: None,
                prepared: None,
                total,
                table: vec![EMPTY; total.div_ceil(BLOCK)],
                seeded: false,
                failed: false,
            });
        }
        let reader = ImportReader::open(path).ok()?;
        let metadata = reader.metadata();
        let (source, metadata, frames, total) = if let Some(total) = metadata.frames {
            let total = usize::try_from(total).ok()?;
            if total == 0 || total > MAX_FRAMES {
                return None;
            }
            (Some(reader), metadata, Vec::new(), total)
        } else {
            let decoded = ndms_import::decode_preview(path, MAX_FRAMES, || false).ok()?;
            let total = decoded.audio.frames.len();
            (None, decoded.metadata, decoded.audio.frames, total)
        };
        let mut job = Self {
            source,
            disk: None,
            metadata,
            frames,
            decoded: None,
            prepared: None,
            total,
            table: vec![EMPTY; total.div_ceil(BLOCK)],
            seeded: false,
            failed: false,
        };
        if job.done() {
            job.update_table(0);
            job.prepare_placement();
        }
        Some(job)
    }

    fn done(&self) -> bool {
        !self.failed && self.decoded_frames() == self.total
    }

    fn source_frames(&self) -> usize {
        self.metadata
            .frames
            .map_or(self.total, |frames| frames as usize)
    }

    fn decoded_frames(&self) -> usize {
        self.disk
            .as_ref()
            .map_or_else(|| self.frames().len(), |disk| disk.decoded)
    }

    fn analysis_frames(&self) -> Option<Cow<'_, [[f32; 2]]>> {
        let Some(job) = &self.disk else {
            return Some(Cow::Borrowed(self.frames()));
        };
        let mut pcm = Vec::new();
        pcm.try_reserve_exact(self.total).ok()?;
        pcm.resize(self.total, [0.0; 2]);
        (job.source
            .staged()?
            .source()
            .read_frames(0, &mut pcm)
            .ok()?
            == self.total)
            .then_some(Cow::Owned(pcm))
    }

    fn frames(&self) -> &[[f32; 2]] {
        self.decoded
            .as_ref()
            .map_or(&self.frames, |audio| audio.frames.as_slice())
    }

    fn prepare_placement(&mut self) {
        let audio = Arc::new(Audio {
            sample_rate: self.metadata.sample_rate,
            frames: std::mem::take(&mut self.frames),
        });
        // Completed decoding is still usable for analysis when durable staging fails.
        self.prepared = PreparedAudio::stage(Arc::clone(&audio), self.metadata.channels).ok();
        self.decoded = Some(audio);
    }

    fn step(&mut self, max_frames: i64) -> i32 {
        if self.failed {
            return -1;
        }
        if self.done() {
            return 0;
        }
        let start = self.decoded_frames();
        let count = usize::try_from(max_frames.max(1))
            .unwrap_or(usize::MAX)
            .min(self.total - start);
        if let Some(job) = &mut self.disk {
            let Some(staged) = job.source.stage() else {
                self.failed = true;
                return -1;
            };
            let overview = Arc::get_mut(&mut job.overview).expect("unpublished import overview");
            let end = start + count;
            let mut pcm = [[0.0; 2]; 8192];
            while job.decoded < end {
                let len = (end - job.decoded).min(pcm.len());
                let pcm = &mut pcm[..len];
                if staged.source().read_frames(job.decoded, pcm).ok() != Some(len) {
                    self.failed = true;
                    return -1;
                }
                overview.push(pcm);
                job.decoded += len;
            }
            let done = end == self.total;
            if !self.seeded || done {
                let first = if self.seeded { 0 } else { start / BLOCK };
                for bucket in first..end.div_ceil(BLOCK) {
                    self.table[bucket] = overview.pair(bucket);
                }
            }
            return i32::from(!done);
        }
        let Some(source) = self.source.as_mut() else {
            return -1;
        };
        let Ok(decoded) = source.read(count) else {
            self.failed = true;
            return -1;
        };
        if (start == 0 && decoded.is_empty()) || self.frames.try_reserve(decoded.len()).is_err() {
            self.failed = true;
            return -1;
        }
        if decoded.len() < count {
            self.total = start + decoded.len();
            self.table.truncate(self.total.div_ceil(BLOCK));
        }
        self.frames.extend(decoded);
        if self.done() {
            self.source = None;
            self.update_table(if self.seeded { 0 } else { start });
            self.prepare_placement();
            0
        } else {
            if !self.seeded {
                self.update_table(start);
            }
            1
        }
    }

    fn update_table(&mut self, start: usize) {
        let decoded = self.frames.len();
        for (bucket, frames) in self.table[start / BLOCK..]
            .iter_mut()
            .zip(self.frames[start / BLOCK * BLOCK..].chunks(BLOCK))
        {
            *bucket = peak(frames);
        }
        if decoded < self.total && !decoded.is_multiple_of(BLOCK) {
            let bucket = &mut self.table[decoded / BLOCK];
            bucket[0] = bucket[0].min(0.0);
            bucket[1] = bucket[1].max(0.0);
        }
    }

    fn preview_peaks(&self, out: *mut f32, count: usize) {
        let frames = self.frames();
        for index in 0..count {
            let start = self.total * index / count;
            let end = self.total * (index + 1) / count;
            let pair = if self.disk.is_some() || self.seeded && !self.done() {
                self.table[start / BLOCK..end.div_ceil(BLOCK)]
                    .iter()
                    .copied()
                    .fold(EMPTY, merge)
            } else if start < frames.len() {
                peak(&frames[start..end.min(frames.len())])
            } else {
                EMPTY
            };
            // The caller owns `2 * count` aligned writable floats, validated by the export.
            unsafe { ptr::copy_nonoverlapping(pair.as_ptr(), out.add(index * 2), 2) };
        }
    }
}

fn mix([left, right]: [f32; 2]) -> f32 {
    0.5 * left + 0.5 * right
}
fn merge([lo, hi]: [f32; 2], [other_lo, other_hi]: [f32; 2]) -> [f32; 2] {
    [lo.min(other_lo), hi.max(other_hi)]
}
fn peak(frames: &[[f32; 2]]) -> [f32; 2] {
    frames
        .iter()
        .copied()
        .map(mix)
        .fold(EMPTY, |acc, s| merge(acc, [s, s]))
}

fn with_job<T: Clone>(
    handle: *const NotaAudioImport,
    fallback: T,
    invoke: impl FnOnce(&mut Job) -> T,
) -> T {
    guarded(fallback.clone(), || {
        let Some(job) = JOBS
            .lock()
            .ok()
            .and_then(|jobs| jobs.get(&handle.addr()).cloned())
        else {
            return fallback;
        };
        let Ok(mut job) = job.lock() else {
            return fallback;
        };
        invoke(&mut job)
    })
}

#[cfg(test)]
pub(crate) fn completed_audio(job: *const NotaAudioImport) -> Option<PreparedAudio> {
    with_job(job, None, |job| job.prepared.clone())
}

pub(crate) fn completed_import(job: *const NotaAudioImport) -> Option<ImportedAudio> {
    with_job(job, None, |job| {
        if !job.done() {
            return None;
        }
        if let Some(disk) = &job.disk {
            Some(ImportedAudio::Disk(
                disk.source.staged()?.clone(),
                Arc::clone(&disk.overview),
            ))
        } else {
            job.prepared.clone().map(ImportedAudio::Memory)
        }
    })
}

fn valid<T>(ptr: *const T, count: usize) -> bool {
    !ptr.is_null() && ptr.is_aligned() && count <= (isize::MAX as usize) / size_of::<T>()
}

/// # Safety
/// `path` must be null or a readable NUL terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_audio_import_open(path: *const c_char) -> *mut NotaAudioImport {
    guarded(ptr::null_mut(), || {
        if path.is_null() {
            return ptr::null_mut();
        }
        let Ok(path) = (unsafe { CStr::from_ptr(path) }).to_str() else {
            return ptr::null_mut();
        };
        let Some(job) = Job::open(Path::new(path)) else {
            return ptr::null_mut();
        };
        let Ok(token) = NEXT_JOB.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
            value.checked_add(1)
        }) else {
            return ptr::null_mut();
        };
        let Ok(mut jobs) = JOBS.lock() else {
            return ptr::null_mut();
        };
        jobs.insert(token, Arc::new(Mutex::new(job)));
        ptr::without_provenance_mut(token)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_audio_import_close(job: *mut NotaAudioImport) {
    guarded((), || {
        if let Ok(mut jobs) = JOBS.lock() {
            jobs.remove(&job.addr());
        }
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_audio_import_step(job: *mut NotaAudioImport, max_frames: i64) -> i32 {
    with_job(job, -1, |job| job.step(max_frames))
}

/// # Safety
/// `out` must point to writable storage for one `NotaAudioImportInfo` or be null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_audio_import_info(
    job: *const NotaAudioImport,
    out: *mut NotaAudioImportInfo,
) -> NotaResult {
    if !valid(out, 1) {
        return NotaResult::InvalidArg;
    }
    with_job(job, NotaResult::InvalidArg, |job| {
        unsafe {
            out.write(NotaAudioImportInfo {
                channels: i32::from(job.metadata.source_channels),
                sample_rate: f64::from(job.metadata.sample_rate),
                total_frames: job.source_frames() as i64,
                decoded_frames: job.decoded_frames() as i64,
                done: i32::from(job.done()),
            })
        };
        NotaResult::Ok
    })
}

/// # Safety
/// `out` must be null or point to `2 * max_points` writable floats for a positive capacity.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_audio_import_peaks(
    job: *const NotaAudioImport,
    out: *mut f32,
    max_points: i32,
) -> i32 {
    let Ok(max_points) = usize::try_from(max_points) else {
        return 0;
    };
    let Some(capacity) = max_points.checked_mul(2) else {
        return 0;
    };
    if max_points == 0 || !valid(out, capacity) {
        return 0;
    }
    with_job(job, 0, |job| {
        let count = max_points.min(job.total);
        job.preview_peaks(out, count);
        count as i32
    })
}

/// # Safety
/// `out` must be null for a size query or point to `max_floats` writable floats.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_audio_import_peak_table(
    job: *const NotaAudioImport,
    out: *mut f32,
    max_floats: i64,
) -> i64 {
    with_job(job, 0, |job| {
        let total = job.table.len() * 2;
        if out.is_null() {
            return total as i64;
        }
        let Ok(cap) = usize::try_from(max_floats) else {
            return 0;
        };
        let count = cap.min(total);
        if !valid(out, cap) {
            return 0;
        }
        unsafe { ptr::copy_nonoverlapping(job.table.as_ptr().cast::<f32>(), out, count) };
        count as i64
    })
}

/// # Safety
/// `table` must be null or point to `count` readable floats.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_audio_import_seed_peak_table(
    job: *mut NotaAudioImport,
    table: *const f32,
    count: i64,
) -> i32 {
    let Ok(count) = usize::try_from(count) else {
        return 0;
    };
    if !valid(table, count) {
        return 0;
    }
    with_job(job, 0, |job| {
        if job.done() || job.failed || count != job.table.len() * 2 {
            return 0;
        }
        let values = unsafe { std::slice::from_raw_parts(table, count) };
        if values.iter().any(|value| !value.is_finite()) {
            return 0;
        }
        for (pair, values) in job.table.iter_mut().zip(values.chunks_exact(2)) {
            *pair = [values[0], values[1]];
        }
        job.seeded = true;
        1
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_audio_import_detect_tempo(job: *const NotaAudioImport) -> f64 {
    with_job(job, 0.0, |job| {
        if job.done()
            && let Some(pcm) = job.analysis_frames()
        {
            detect_tempo(&pcm, job.metadata.sample_rate)
        } else {
            0.0
        }
    })
}

/// # Safety
/// `out` must point to writable storage for one `NotaSampleAnalysis` or be null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_audio_import_analyze(
    job: *const NotaAudioImport,
    out: *mut NotaSampleAnalysis,
) -> NotaResult {
    if !valid(out, 1) {
        return NotaResult::InvalidArg;
    }
    with_job(job, NotaResult::InvalidArg, |job| {
        if !job.done() {
            return NotaResult::InvalidArg;
        }
        let Some(result) = job
            .analysis_frames()
            .and_then(|pcm| analyze(&pcm, job.metadata, job.source_frames()))
        else {
            return NotaResult::Unknown;
        };
        unsafe { out.write(result) };
        NotaResult::Ok
    })
}

fn frame_limit(sample_rate: u32, seconds: f64) -> usize {
    if seconds > 0.0 {
        (seconds * f64::from(sample_rate)).max(1.0) as usize
    } else {
        usize::MAX
    }
}

/// The first `seconds` of a file, with the length that its header declares.
fn head(path: &Path, seconds: f64) -> Option<(Audio, AudioMetadata, usize)> {
    let mut reader = ImportReader::open(path).ok()?;
    let metadata = reader.metadata();
    let limit = frame_limit(metadata.sample_rate, seconds);
    if let Some(total) = metadata.frames {
        let total = usize::try_from(total).ok()?;
        let count = total.min(limit);
        if count > MAX_FRAMES {
            return None;
        }
        let frames = reader.read(count).ok().filter(|pcm| !pcm.is_empty())?;
        Some((
            Audio {
                sample_rate: metadata.sample_rate,
                frames,
            },
            metadata,
            total,
        ))
    } else {
        let mut decoded = ndms_import::decode_preview(path, usize::MAX, || false).ok()?;
        let total = decoded.audio.frames.len();
        let count = total.min(limit);
        if count > MAX_FRAMES {
            return None;
        }
        decoded.audio.frames.truncate(count);
        Some((decoded.audio, decoded.metadata, total))
    }
}

/// # Safety
/// `path` must be null or a NUL terminated readable string. `out` is null or writable storage for one analysis.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_sample_analyze_file(
    path: *const c_char,
    max_seconds: f64,
    out: *mut NotaSampleAnalysis,
) -> NotaResult {
    guarded(NotaResult::Unknown, || {
        if path.is_null() || !valid(out, 1) || !max_seconds.is_finite() {
            return NotaResult::InvalidArg;
        }
        let Ok(path) = (unsafe { CStr::from_ptr(path) }).to_str() else {
            return NotaResult::InvalidArg;
        };
        let path = Path::new(path);
        let Some((audio, metadata, total)) = head(path, max_seconds) else {
            return NotaResult::Unknown;
        };
        let Some(result) = analyze(&audio.frames, metadata, total) else {
            return NotaResult::Unknown;
        };
        unsafe { out.write(result) };
        NotaResult::Ok
    })
}

/// # Safety
/// `path` must be null or a readable C string. Non-null `out` and `sample_rate` must
/// provide `cap` writable floats and one writable double, respectively.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_file_decode_mono(
    path: *const c_char,
    max_seconds: f64,
    out: *mut f32,
    cap: i64,
    sample_rate: *mut f64,
) -> i64 {
    guarded(0, || {
        if path.is_null()
            || !max_seconds.is_finite()
            || (!sample_rate.is_null() && !valid(sample_rate, 1))
        {
            return 0;
        }
        let Ok(path) = (unsafe { CStr::from_ptr(path) }).to_str() else {
            return 0;
        };
        let limit = |rate| frame_limit(rate, max_seconds).min(MAX_FRAMES + 1);
        let Ok((samples, rate)) = ndms_import::decode_mono(Path::new(path), limit) else {
            return 0;
        };
        if samples.len() > MAX_FRAMES {
            return 0;
        }
        if !sample_rate.is_null() {
            unsafe { sample_rate.write(f64::from(rate)) };
        }
        if out.is_null() {
            return samples.len() as i64;
        }
        let Ok(cap) = usize::try_from(cap) else {
            return 0;
        };
        if !valid(out, cap) {
            return 0;
        }
        let count = cap.min(samples.len());
        unsafe { out.copy_from_nonoverlapping(samples.as_ptr(), count) };
        count as i64
    })
}

#[cfg(test)]
mod tests {
    use std::ffi::CString;
    use std::fs::{self, OpenOptions};
    use std::io::Write;
    use std::mem::MaybeUninit;

    use super::*;

    #[test]
    fn truncated_flac_keeps_complete_frames_without_padding_or_seeded_peaks() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("short.flac");
        let mut encoder =
            ndms_export::StreamingEncoder::open_flac(&path, 48_000, 16, false).unwrap();
        let pcm = (0..48_000)
            .map(|i| [(i as f32 * 0.05).sin() * 0.5; 2])
            .collect::<Vec<_>>();
        encoder.write(&pcm).unwrap();
        encoder.finish().unwrap();
        let original = ndms_import::decode(&path).unwrap().0;
        let bytes = fs::read(&path).unwrap();
        fs::write(&path, &bytes[..bytes.len() * 6 / 10]).unwrap();
        assert!(ndms_import::decode(&path).is_err());
        assert!(
            ndms_import::Preview::open(&path)
                .unwrap()
                .read_frames(0, 48_000)
                .is_err()
        );

        let name = CString::new(path.to_str().unwrap()).unwrap();
        let mut expected = None;
        for step in [48_000, 4_096, 3_799, 257] {
            let job = unsafe { nota_audio_import_open(name.as_ptr()) };
            assert!(!job.is_null());
            let count = unsafe { nota_audio_import_peak_table(job, ptr::null_mut(), 0) };
            let seed = vec![0.88; count as usize];
            assert_eq!(
                unsafe { nota_audio_import_seed_peak_table(job, seed.as_ptr(), count) },
                1
            );
            let mut status = 1;
            for _ in 0..=48_000 / step {
                status = nota_audio_import_step(job, step);
                if status != 1 {
                    break;
                }
            }
            assert_eq!(status, 0, "step size {step}");
            assert_eq!(nota_audio_import_step(job, step), 0);
            let mut info = MaybeUninit::uninit();
            assert_eq!(
                unsafe { nota_audio_import_info(job, info.as_mut_ptr()) },
                NotaResult::Ok
            );
            let info = unsafe { info.assume_init() };
            assert_eq!(info.done, 1);
            assert_eq!(info.total_frames, 48_000);
            let len = usize::try_from(info.decoded_frames).unwrap();
            assert!((1..48_000).contains(&len));
            assert_eq!(*expected.get_or_insert(len), len);
            let Some(ImportedAudio::Memory(staged)) = completed_import(job) else {
                panic!("the valid prefix must be placeable");
            };
            let frames = &staged.audio().frames;
            assert_eq!(frames, &original.frames[..len]);
            let mut table = vec![0.; seed.len()];
            let actual = unsafe { nota_audio_import_peak_table(job, table.as_mut_ptr(), count) };
            assert_eq!(actual as usize, len.div_ceil(BLOCK) * 2);
            for (pair, block) in table.chunks_exact(2).zip(frames.chunks(BLOCK)) {
                assert_eq!(pair, peak(block));
            }
            let mut analysis = MaybeUninit::uninit();
            assert_eq!(
                unsafe { nota_audio_import_analyze(job, analysis.as_mut_ptr()) },
                NotaResult::Ok
            );
            assert_eq!(unsafe { analysis.assume_init() }.duration_sec, 1.0);
            nota_audio_import_close(job);
        }

        fs::write(&path, &bytes[..bytes.len().min(128)]).unwrap();
        let empty = unsafe { nota_audio_import_open(name.as_ptr()) };
        if !empty.is_null() {
            assert_eq!(nota_audio_import_step(empty, 48_000), -1);
            assert_eq!(nota_audio_import_step(empty, 48_000), -1);
            assert!(completed_import(empty).is_none());
            nota_audio_import_close(empty);
        }
    }

    // nota_engine_import.cpp:54,94,154
    #[test]
    fn f0903_the_c_abi_reports_and_averages_every_channel_of_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("three.wav");
        let mut wav = b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x03\0".to_vec();
        wav.extend(48_000_u32.to_le_bytes());
        wav.extend((48_000_u32 * 6).to_le_bytes());
        wav.extend(b"\x06\0\x10\0data");
        wav.extend((4_800_u32 * 6).to_le_bytes());
        for frame in 0..4_800_i16 {
            // The third channel is the only one that changes the mean.
            for sample in [frame, -frame, 3 * frame] {
                wav.extend(sample.to_le_bytes());
            }
        }
        let size = wav.len() as u32 - 8;
        wav[4..8].copy_from_slice(&size.to_le_bytes());
        fs::write(&path, wav).unwrap();
        let name = CString::new(path.to_str().unwrap()).unwrap();

        let job = unsafe { nota_audio_import_open(name.as_ptr()) };
        assert_eq!(nota_audio_import_step(job, 48_000), 0);
        let mut info = MaybeUninit::uninit();
        unsafe { nota_audio_import_info(job, info.as_mut_ptr()) };
        assert_eq!(unsafe { info.assume_init() }.channels, 3);
        nota_audio_import_close(job);
        let mut analysis = MaybeUninit::uninit();
        let status =
            unsafe { nota_sample_analyze_file(name.as_ptr(), 60.0, analysis.as_mut_ptr()) };
        assert_eq!(status, NotaResult::Ok);
        assert_eq!(unsafe { analysis.assume_init() }.channels, 3);

        let (mut mono, mut rate) = (vec![0.; 4_800], 0.);
        let mut read = |seconds, cap| unsafe {
            nota_file_decode_mono(name.as_ptr(), seconds, mono.as_mut_ptr(), cap, &mut rate)
        };
        assert_eq!(read(0.05, 4_800), 2_400);
        assert_eq!(read(0., 4_800), 4_800);
        assert_eq!(rate, 48_000.);
        for (frame, sample) in mono.into_iter().enumerate() {
            assert!((sample - frame as f32 / 32_768.).abs() < 1e-6);
        }
    }

    // Nota finishes at the last frame its decoder returns and joins the frames on both sides of a
    // damaged FLAC frame (AudioImport.cpp 147-192, FlacCodec.cpp).
    #[test]
    fn damaged_flac_and_cut_wav_keep_their_readable_frames_in_the_job_and_the_staged_import() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("take.bin");
        let pcm = (0..48_000)
            .map(|i| [(i as f32 * 0.05).sin() * 0.5, (i as f32 * 0.01).cos() * 0.5])
            .collect::<Vec<_>>();
        let mut encoder =
            ndms_export::StreamingEncoder::open_flac(&path, 48_000, 16, false).unwrap();
        encoder.write(&pcm).unwrap();
        encoder.finish().unwrap();
        let flac = fs::read(&path).unwrap();
        let whole = ndms_import::decode(&path).unwrap().0.frames;
        let block = 4_096;
        let mut damaged = flac.clone();
        // One flipped byte in the middle spoils one frame.
        damaged[flac.len() / 2] ^= 0x55;
        fs::write(&path, &damaged).unwrap();
        let stage = dir.path().join("stage");
        fs::create_dir(&stage).unwrap();
        let staged = |path| {
            let staged = ndms_import::stage_import(path, &stage).unwrap();
            ndms_import::decode(&staged.wav_path).unwrap().0.frames
        };
        let imported = staged(&path);
        assert_eq!(imported.len(), 48_000 - block);
        let gap = whole
            .chunks(block)
            .zip(imported.chunks(block))
            .take_while(|(a, b)| a == b)
            .count()
            * block;
        assert!((block..48_000 - block).contains(&gap));
        assert_eq!(imported[..gap], whole[..gap]);
        assert_eq!(imported[gap..], whole[gap + block..]);
        let import = |step| {
            let name = CString::new(path.to_str().unwrap()).unwrap();
            let job = unsafe { nota_audio_import_open(name.as_ptr()) };
            assert!(!job.is_null());
            while nota_audio_import_step(job, step) == 1 {}
            let mut info = MaybeUninit::uninit();
            let status = unsafe { nota_audio_import_info(job, info.as_mut_ptr()) };
            assert_eq!(status, NotaResult::Ok);
            let info = unsafe { info.assume_init() };
            let Some(ImportedAudio::Memory(audio)) = completed_import(job) else {
                panic!("the readable frames must be placeable");
            };
            nota_audio_import_close(job);
            assert_eq!(info.decoded_frames as usize, audio.audio().frames.len());
            (info.total_frames, audio.audio().frames.clone())
        };
        for step in [48_000, 5_000, 257] {
            assert_eq!(import(step), (48_000, imported.clone()), "step size {step}");
        }

        Audio {
            sample_rate: 48_000,
            frames: pcm.clone(),
        }
        .write_wav(&dir.path().join("whole.wav"))
        .unwrap();
        let wav = fs::read(dir.path().join("whole.wav")).unwrap();
        fs::write(&path, &wav[..wav.len() - 4_001]).unwrap();
        assert_eq!(staged(&path), pcm[..47_499]);
        for step in [48_000, 5_000] {
            assert_eq!(import(step), (48_000, pcm[..47_499].to_vec()));
        }
    }

    #[test]
    fn sample_analysis_reopens_wav_with_appended_byte() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tops.wav");
        let sample_rate = 24_000;
        let audio = Audio {
            sample_rate,
            frames: (0..180_000)
                .map(|i| {
                    let offset = (i % 11_250) as f32;
                    let sample = if offset < 300.0 {
                        (1.0 - offset / 300.0) * if i % 2 == 0 { 0.6 } else { -0.6 }
                    } else {
                        0.0
                    };
                    [sample; 2]
                })
                .collect(),
        };
        audio.write_wav_with_channels(&path, 1).unwrap();
        let wav = fs::read(&path).unwrap();
        let c_path = CString::new(path.to_str().unwrap()).unwrap();
        let analyze = || {
            let mut out = MaybeUninit::uninit();
            let status =
                unsafe { nota_sample_analyze_file(c_path.as_ptr(), 60.0, out.as_mut_ptr()) };
            (status == NotaResult::Ok).then(|| unsafe { out.assume_init() })
        };

        let before = analyze().expect("analyze the original WAV");
        assert_eq!(before.duration_sec, 7.5);
        assert_eq!(before.bpm.round(), 128.0);
        OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(b"x")
            .unwrap();
        let after = analyze().expect("reanalyze after bytes are appended outside RIFF");
        assert_eq!(after.duration_sec, before.duration_sec);
        assert_eq!(after.bpm, before.bpm);
        assert_eq!(after.timbre, before.timbre);
        assert!(ndms_import::decode(&path).is_err());
        assert!(WavReader::open(File::open(&path).unwrap()).is_err());

        // Nota analyses what its importer reads: the frames before the cut, with the duration
        // from the header (nota_engine_import.cpp 141-149, AudioImport.cpp 147-192).
        fs::write(&path, &wav[..wav.len() - 1]).unwrap();
        let cut = analyze().expect("truncated RIFF payload");
        assert_eq!(cut.duration_sec, before.duration_sec);

        let mut bad_chunk = wav.clone();
        let data_size = u32::from_le_bytes(bad_chunk[40..44].try_into().unwrap());
        bad_chunk[40..44].copy_from_slice(&(data_size + 4).to_le_bytes());
        bad_chunk.extend_from_slice(b"xxxx");
        fs::write(&path, bad_chunk).unwrap();
        let long = analyze().expect("data chunk extends outside RIFF");
        assert_eq!(long.duration_sec, 180_001.0 / f64::from(sample_rate));
        fs::write(&path, &wav[..40]).unwrap();
        assert!(analyze().is_none(), "no data chunk");
    }
}
