// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from MosaicProgram.cpp loadProgram at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use std::sync::{LazyLock, Mutex};

use ndms_media::WavReader;

use super::*;

type Pcm = (Arc<Audio>, u16);

struct Request {
    key: MosaicSourceKey,
    slots: Vec<usize>,
    disk_bytes: u64,
}

struct Job {
    granted: Option<File>,
    requests: Vec<Request>,
}

struct Batch<'a> {
    loading: Option<(&'a MosaicLoader, MosaicAddress)>,
    state: Mutex<State>,
}

struct State {
    progress: MosaicProgress,
    files: Vec<Option<MosaicZoneAsset>>,
    remaining: usize,
    error: Option<InstrumentError>,
}

const TOO_LARGE: InstrumentError = InstrumentError::Invalid("Mosaic program exceeds PCM limit");

impl State {
    fn reserve(&mut self, count: usize) -> Result<(), InstrumentError> {
        if count == 0 {
            return Err(InstrumentError::Invalid("Mosaic sample is empty"));
        }
        let Some(remaining) = self.remaining.checked_sub(count) else {
            // Which files fit would depend on the workers, so the whole load ends.
            self.error.get_or_insert(TOO_LARGE);
            return Err(TOO_LARGE);
        };
        self.remaining = remaining;
        Ok(())
    }

    /// Leave a file that cannot be read without audio, and count it as missing.
    fn skip(&mut self, request: Request) {
        for _ in request.slots {
            self.finish_file(request.disk_bytes);
        }
    }

    fn finish_file(&mut self, disk_bytes: u64) {
        self.progress.files_done += 1;
        self.progress.disk_done = self.progress.disk_done.saturating_add(disk_bytes);
    }

    fn install(&mut self, request: Request, (audio, channels): Pcm) {
        for slot in request.slots {
            self.files[slot] = Some(MosaicZoneAsset {
                key: request.key.clone(),
                audio: audio.clone(),
                channels,
            });
            self.finish_file(request.disk_bytes);
            self.progress.pcm_bytes += audio.frames.len() as u64 * u64::from(channels) * 4;
        }
    }
}

impl Batch<'_> {
    fn check(&self) -> Result<(), InstrumentError> {
        if let Some((loader, _)) = self.loading {
            loader.check()?;
        }
        if self.state.lock().unwrap().error.is_some() {
            return Err(std::io::Error::from(std::io::ErrorKind::Interrupted).into());
        }
        Ok(())
    }

    fn report(&self, progress: MosaicProgress) {
        if let Some((loader, target)) = self.loading {
            (loader.report)(target, progress);
        }
    }

    fn run(&self, job: Job) {
        if let Err(error) = self.decode(job) {
            self.state.lock().unwrap().error.get_or_insert(error);
        }
    }

    /// Like Nota's loader, go on past a file that does not decode (MosaicProgram.cpp 193-199).
    /// Stop when the load is cancelled, runs out of memory or reads a file that changes.
    fn decode(&self, job: Job) -> Result<(), InstrumentError> {
        let mut granted = job.granted;
        let mut font = None;
        for request in job.requests {
            self.check()?;
            let sample = self.sample(&request.key, &mut granted, &mut font);
            self.check()?;
            let mut state = self.state.lock().unwrap();
            match sample {
                Ok(sample) => state.install(request, sample),
                Err(_) => state.skip(request),
            }
            self.report(state.progress);
        }
        Ok(())
    }

    /// The path still names the file whose size and version were read before the load.
    fn unchanged(
        &self,
        key: &MosaicSourceKey,
        metadata: std::io::Result<std::fs::Metadata>,
    ) -> Result<(), InstrumentError> {
        if metadata.is_ok_and(|metadata| key.verify(metadata).is_ok()) {
            return Ok(());
        }
        const CHANGED: InstrumentError =
            InstrumentError::Invalid("Mosaic source changed during loading");
        self.state.lock().unwrap().error.get_or_insert(CHANGED);
        Err(CHANGED)
    }

    fn sample(
        &self,
        key: &MosaicSourceKey,
        granted: &mut Option<File>,
        font: &mut Option<SoundFont>,
    ) -> Result<Pcm, InstrumentError> {
        if let Some(sample) = key.cached() {
            self.state.lock().unwrap().reserve(sample.0.frames.len())?;
            return Ok(sample);
        }
        let path = &key.canonical_path;
        let sample = if key.font_sample < 0 {
            self.wav(key)?
        } else {
            if font.is_none() {
                let file = match granted.take() {
                    Some(file) => file,
                    None => File::open(path)?,
                };
                self.unchanged(key, file.metadata())?;
                *font = Some(SoundFont::read(file)?);
            }
            let font = font.as_mut().unwrap();
            let audio = font.sample(
                key.font_sample as u64,
                key.pre_frames,
                key.post_frames,
                |count| self.state.lock().unwrap().reserve(count),
                || self.check(),
            )?;
            self.unchanged(key, font.metadata())?;
            (Arc::new(audio), 1)
        };
        self.check()?;
        self.unchanged(key, std::fs::metadata(path))?;
        Ok(key.remember(sample))
    }

    fn wav(&self, key: &MosaicSourceKey) -> Result<Pcm, InstrumentError> {
        let file = File::open(&key.canonical_path)?;
        self.unchanged(key, file.metadata())?;
        let mut reader = WavReader::open(file)?;
        self.state.lock().unwrap().reserve(reader.len())?;
        let mut frames = Vec::new();
        frames
            .try_reserve_exact(reader.len())
            .map_err(|_| ndms_media::MediaError::TooLarge)?;
        while frames.len() < reader.len() {
            self.check()?;
            let offset = frames.len();
            frames.resize((offset + 16384).min(reader.len()), [0.0; 2]);
            if reader.read_frames(offset, &mut frames[offset..])? != frames.len() - offset {
                return Err(InstrumentError::Invalid("truncated Mosaic sample"));
            }
        }
        Ok((
            Arc::new(Audio {
                sample_rate: reader.sample_rate(),
                frames,
            }),
            reader.channels(),
        ))
    }
}

// Keep decode concurrency bounded across graph rebuilds and project validation.
static WORKERS: LazyLock<Option<rayon_core::ThreadPool>> = LazyLock::new(|| {
    let cores = std::thread::available_parallelism().map_or(1, usize::from);
    rayon_core::ThreadPoolBuilder::new()
        .thread_name(|index| format!("ndms-mosaic-{index}"))
        .num_threads((cores / 2).clamp(1, 4))
        .build()
        .ok()
});

pub(super) fn read(
    doc: &ProjectDocument,
    references: Vec<Reference>,
    samples: &Value,
    loading: Option<(&MosaicLoader, MosaicAddress)>,
) -> Result<MosaicReadback, InstrumentError> {
    let mut state = State {
        progress: MosaicProgress {
            files_total: references.len(),
            ..Default::default()
        },
        files: vec![None; references.len()],
        remaining: MAX_MOSAIC_PCM_FRAMES,
        error: None,
    };
    let mut granted = BTreeMap::new();
    let mut versions = BTreeMap::new();
    let mut shares = BTreeMap::new();
    let mut sources = BTreeMap::<MosaicSourceKey, (Vec<usize>, Option<Pcm>)>::new();
    for (slot, source) in references.into_iter().enumerate() {
        if let Some((loader, _)) = loading {
            loader.check()?;
        }
        let name = source.name(samples)?;
        if name.starts_with("data:") {
            state.progress.files_done += 1;
            continue;
        }
        let staged = (source.index < 0)
            .then(|| doc.prepared_audio(Path::new(name)))
            .flatten();
        let key = if let Some(asset) = staged {
            let info = asset.info();
            MosaicSourceKey {
                canonical_path: asset.path().to_owned(),
                font_sample: -1,
                pre_frames: 0,
                post_frames: 0,
                disk_bytes: 44 + info.frames as u64 * u64::from(info.channels) * 4,
                modified: None,
                identity: cache::Identity::Staged(info.digest),
            }
        } else {
            let path = match source.resolve_path(doc, name, &mut granted) {
                Err(InstrumentError::Asset(ProjectError::MissingSample(_))) => None,
                path => path?,
            };
            let Some(path) = path else {
                state.progress.files_done += 1;
                continue;
            };
            let metadata = match versions.entry(path.clone()) {
                std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::btree_map::Entry::Vacant(entry) => {
                    entry.insert(match granted.get(&path) {
                        Some(file) if source.index >= 0 => file.metadata()?,
                        _ => std::fs::metadata(&path)?,
                    })
                }
            };
            if source.index >= 0 {
                *shares.entry(path.clone()).or_insert(0_u64) += 1;
            }
            source.disk_key(path, metadata)
        };
        sources
            .entry(key)
            .or_insert_with(|| {
                (
                    Vec::new(),
                    staged.map(|asset| (asset.audio().clone(), asset.channels())),
                )
            })
            .0
            .push(slot);
    }

    let mut jobs = BTreeMap::<PathBuf, Job>::new();
    for (key, (slots, staged)) in sources {
        let disk_bytes = if key.font_sample < 0 {
            key.disk_bytes
        } else {
            key.disk_bytes / shares[&key.canonical_path]
        };
        state.progress.disk_total = state
            .progress
            .disk_total
            .saturating_add(disk_bytes.saturating_mul(slots.len() as u64));
        let request = Request {
            key,
            slots,
            disk_bytes,
        };
        if let Some(sample) = staged.or_else(|| request.key.cached()) {
            state.reserve(sample.0.frames.len())?;
            state.install(request, sample);
        } else {
            let path = &request.key.canonical_path;
            let job = jobs.entry(path.clone()).or_insert_with(|| Job {
                granted: granted.remove(path),
                requests: Vec::new(),
            });
            job.requests.push(request);
        }
    }

    let initial = state.progress;
    let batch = Batch {
        loading,
        state: Mutex::new(state),
    };
    if !jobs.is_empty() {
        batch.report(initial);
        batch.check()?;
        if let Some(workers) = WORKERS.as_ref() {
            let batch = &batch;
            workers.scope_fifo(|scope| {
                for job in jobs.into_values() {
                    scope.spawn_fifo(move |_| batch.run(job));
                }
            });
        } else {
            for job in jobs.into_values() {
                batch.run(job);
            }
        }
    }
    let state = batch.state.into_inner().unwrap();
    if let Some(error) = state.error {
        return Err(error);
    }
    // A hit may have been replaced while a slower file was still decoding.
    for asset in state.files.iter().flatten() {
        if let Some((loader, _)) = loading {
            loader.check()?;
        }
        let path = &asset.key.canonical_path;
        if versions.remove(path).is_some() {
            asset.key.verify(std::fs::metadata(path)?)?;
        }
    }
    if let Some((loader, _)) = loading {
        loader.check()?;
    }
    Ok(MosaicReadback {
        missing: state.files.iter().filter(|file| file.is_none()).count(),
        files: state.files.into(),
        disk_bytes: state.progress.disk_total,
        pcm_bytes: state.progress.pcm_bytes,
        ..Default::default()
    })
}
