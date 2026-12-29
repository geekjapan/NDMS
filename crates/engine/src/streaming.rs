// SPDX-License-Identifier: AGPL-3.0-only
// Bounded WAV read-ahead adapted from Nota's StreamingAudioSource.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{
    collections::{BTreeMap, HashMap},
    fs::File,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use ndms_clip::{ClipPages, PAGE_FRAMES, PageObserver, PageWindow};
use ndms_media::{Audio, DiskAudio, WavReader};

use crate::{RenderError, warp_store::SourceId};

pub const MAX_STREAMED_CLIPS: usize = 128;
const WAIT_LIMIT: Duration = Duration::from_secs(5);
const POLL: Duration = Duration::from_millis(1);

/// Select WAV storage for this prepared graph. Disk never silently decodes a
/// streamed clip into memory when that clip uses an unsupported transform.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum StreamingPolicy {
    #[default]
    Memory,
    Auto {
        threshold_bytes: u64,
    },
    Disk,
}

#[derive(Clone, Copy, Default)]
pub(crate) struct StreamConfig<'a> {
    pub(crate) default: StreamingPolicy,
    pub(crate) overrides: Option<&'a BTreeMap<PathBuf, StreamingPolicy>>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct StreamingStats {
    pub resident_sample_bytes: u64,
    pub stream_cache_bytes: u64,
    pub active_streams: u64,
    pub pages_faulted: u64,
    pub pages_served_async: u64,
    pub pages_served_sync: u64,
    pub rt_underruns: u64,
    pub read_errors: u64,
}

/// Live counter readback for one prepared graph, independent of its WAV pages.
#[derive(Clone)]
pub struct StreamingObserver {
    pub(crate) memory_bytes: u64,
    readback: Option<Arc<Readback>>,
}

impl StreamingObserver {
    pub(crate) fn contains(&self, path: &Path) -> bool {
        self.readback
            .as_ref()
            .is_some_and(|readback| readback.paths.iter().any(|sample| sample == path))
    }

    pub fn stats(&self) -> StreamingStats {
        let mut stats = StreamingStats {
            resident_sample_bytes: self.memory_bytes,
            ..StreamingStats::default()
        };
        if let Some(readback) = &self.readback {
            stats.active_streams = readback.paths.len() as u64;
            stats.read_errors = u64::from(readback.status.failed.load(Ordering::Relaxed));
            for pages in &readback.pages {
                let counts = pages.stats();
                stats.stream_cache_bytes += counts.cache_bytes;
                stats.pages_served_sync += counts.pages_served_sync;
                stats.pages_served_async += counts.pages_served_async;
                stats.rt_underruns += counts.rt_underruns;
            }
            stats.pages_faulted = stats.pages_served_sync + stats.pages_served_async;
            stats.resident_sample_bytes += stats.stream_cache_bytes;
        }
        stats
    }
}

struct Readback {
    status: Arc<Status>,
    paths: Vec<PathBuf>,
    pages: Vec<PageObserver>,
}

#[derive(Clone)]
pub struct StreamingCancellation(Arc<Status>);

impl StreamingCancellation {
    /// Request cancellation, including during a checked offline preload.
    pub fn cancel(&self) {
        self.0.cancelled.store(true, Ordering::Release);
    }
}

#[derive(Default)]
struct Status {
    cancelled: AtomicBool,
    failed: AtomicBool,
}

#[derive(Clone)]
pub(crate) enum AudioStorage {
    Memory(Arc<Audio>, u16),
    Disk(Arc<DiskAudio>, Option<Arc<ClipPages>>),
}

enum FileStorage {
    Memory(Arc<Audio>, u16),
    Disk(usize),
}

struct Reader {
    /// The sample it reads. A stretched clip's own file has none.
    path: Option<PathBuf>,
    wav: Arc<DiskAudio>,
}

struct Cache {
    reader: usize,
    pages: Arc<ClipPages>,
}

pub(crate) struct AudioLoader<'a> {
    config: StreamConfig<'a>,
    files: HashMap<PathBuf, (FileStorage, SourceId)>,
    readers: Vec<Reader>,
    caches: Vec<Cache>,
    resident_bytes: u64,
}

impl<'a> AudioLoader<'a> {
    pub(crate) fn new(config: StreamConfig<'a>) -> Self {
        Self {
            config,
            files: HashMap::new(),
            readers: Vec::new(),
            caches: Vec::new(),
            resident_bytes: 0,
        }
    }

    pub(crate) fn load(
        &mut self,
        path: PathBuf,
        reference: &str,
        prepared: Option<(&Arc<Audio>, u16)>,
        streamed: Option<&Arc<DiskAudio>>,
        paged: bool,
    ) -> Result<(AudioStorage, SourceId), RenderError> {
        let decode = |source| RenderError::SampleDecode {
            reference: reference.into(),
            source,
        };
        if !self.files.contains_key(&path) {
            let policy = self
                .config
                .overrides
                .and_then(|overrides| overrides.get(&path).copied())
                .unwrap_or(self.config.default);
            let source = match (prepared, streamed) {
                (Some((audio, _)), _) => SourceId::Decoded(Arc::downgrade(audio)),
                (None, Some(wav)) => SourceId::Open(Arc::downgrade(wav)),
                (None, None) => SourceId::file(&path).map_err(|error| decode(error.into()))?,
            };
            let storage = if let Some((audio, channels)) = prepared {
                self.cached_memory(Arc::clone(audio), channels)
            } else if let Some(wav) = streamed {
                let index = self.readers.len();
                self.readers.push(Reader {
                    path: Some(path.clone()),
                    wav: Arc::clone(wav),
                });
                FileStorage::Disk(index)
            } else if policy == StreamingPolicy::Memory {
                let (audio, channels) = Audio::read_with_channels(&path).map_err(decode)?;
                self.cached_memory(Arc::new(audio), channels)
            } else {
                let file = File::open(&path).map_err(|error| decode(error.into()))?;
                let metadata = file.try_clone().map_err(|error| decode(error.into()))?;
                let reader = WavReader::open(metadata).map_err(decode)?;
                let decoded_bytes = reader.len() as u64 * u64::from(reader.source_channels()) * 4;
                let threshold = match policy {
                    StreamingPolicy::Auto { threshold_bytes } => {
                        (threshold_bytes > 0).then_some(threshold_bytes)
                    }
                    _ => None,
                };
                let use_disk = policy == StreamingPolicy::Disk
                    || threshold.is_some_and(|threshold| decoded_bytes > threshold);
                if use_disk {
                    let index = self.readers.len();
                    self.readers.push(Reader {
                        path: Some(path.clone()),
                        wav: Arc::new(DiskAudio::new(reader)),
                    });
                    FileStorage::Disk(index)
                } else {
                    let (audio, channels) =
                        Audio::read_wav_file_with_decoded_limit(&file, threshold)
                            .map_err(decode)?;
                    self.cached_memory(Arc::new(audio), channels)
                }
            };
            self.files.insert(path.clone(), (storage, source));
        }
        let (storage, source) = &self.files[&path];
        let audio = match storage {
            FileStorage::Memory(audio, channels) => {
                AudioStorage::Memory(Arc::clone(audio), *channels)
            }
            FileStorage::Disk(index) => {
                let wav = &self.readers[*index].wav;
                let pages = if paged {
                    if !self.has_streams() {
                        return Err(RenderError::Streaming(
                            "too many streamed clips in one graph",
                        ));
                    }
                    let pages = Arc::new(ClipPages::new(wav.sample_rate, wav.frames));
                    self.caches.push(Cache {
                        reader: *index,
                        pages: Arc::clone(&pages),
                    });
                    Some(pages)
                } else {
                    None
                };
                AudioStorage::Disk(Arc::clone(wav), pages)
            }
        };
        Ok((audio, source.clone()))
    }

    pub(crate) fn has_streams(&self) -> bool {
        self.caches.len() < MAX_STREAMED_CLIPS
    }

    /// Read a clip's own stretched audio ahead like any other streamed clip.
    pub(crate) fn stream_warp(&mut self, wav: &Arc<DiskAudio>, pages: &Arc<ClipPages>) {
        self.caches.push(Cache {
            reader: self.readers.len(),
            pages: Arc::clone(pages),
        });
        self.readers.push(Reader {
            path: None,
            wav: Arc::clone(wav),
        });
    }

    fn cached_memory(&mut self, audio: Arc<Audio>, channels: u16) -> FileStorage {
        self.resident_bytes = self
            .resident_bytes
            .saturating_add(audio.frames.len() as u64 * 8);
        FileStorage::Memory(audio, channels)
    }

    pub(crate) fn start(self) -> Result<(Option<Streams>, StreamingObserver), RenderError> {
        let mut observer = StreamingObserver {
            memory_bytes: self.resident_bytes,
            readback: None,
        };
        if self.readers.is_empty() {
            return Ok((None, observer));
        }
        let status = Arc::new(Status::default());
        let worker_status = Arc::clone(&status);
        let paths = self
            .readers
            .iter()
            .filter_map(|reader| reader.path.clone())
            .collect();
        let pages = self
            .caches
            .iter()
            .map(|cache| cache.pages.observer())
            .collect();
        observer.readback = Some(Arc::new(Readback {
            status: Arc::clone(&status),
            paths,
            pages,
        }));
        if self.caches.is_empty() {
            return Ok((None, observer));
        }
        let worker = thread::Builder::new()
            .name("ndms-wav-pages".into())
            .spawn(move || service(self.readers, &self.caches, &worker_status))
            .map_err(RenderError::StreamWorker)?;
        Ok((
            Some(Streams {
                status,
                _worker: worker,
            }),
            observer,
        ))
    }
}

pub(crate) struct Streams {
    status: Arc<Status>,
    _worker: JoinHandle<()>,
}

impl Streams {
    pub(crate) fn cancellation(&self) -> StreamingCancellation {
        StreamingCancellation(Arc::clone(&self.status))
    }

    pub(crate) fn check_status(&self) -> Result<(), RenderError> {
        if self.status.cancelled.load(Ordering::Acquire) {
            return Err(RenderError::Streaming("streaming cancelled"));
        }
        if self.status.failed.load(Ordering::Acquire) {
            return Err(RenderError::Streaming("WAV page read failed"));
        }
        Ok(())
    }

    pub(crate) fn wait(&self, pages: &ClipPages, window: PageWindow) -> Result<(), RenderError> {
        pages.request(window, true);
        self.wait_for(|| pages.settled(window))
    }

    pub(crate) fn prefill(&self, pages: &ClipPages, window: PageWindow) -> Result<(), RenderError> {
        pages.request(window, false);
        self.wait_for(|| (window.first..=window.last).all(|page| pages.resident(page)))
    }

    fn wait_for(&self, ready: impl Fn() -> bool) -> Result<(), RenderError> {
        let deadline = Instant::now() + WAIT_LIMIT;
        loop {
            self.check_status()?;
            if ready() {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(RenderError::Streaming("timed out waiting for WAV pages"));
            }
            thread::sleep(POLL);
        }
    }
}

impl Drop for Streams {
    fn drop(&mut self) {
        // Retired graphs are reclaimed off the audio callback. A pending disk
        // read owns its handles until it returns; the next page is cancelled.
        self.status.cancelled.store(true, Ordering::Release);
    }
}

fn service(readers: Vec<Reader>, caches: &[Cache], status: &Status) {
    let mut pcm = vec![[0.0; 2]; PAGE_FRAMES];
    while !status.cancelled.load(Ordering::Acquire) {
        let mut worked = false;
        'cache: for cache in caches {
            let Some(request) = cache.pages.requested() else {
                continue;
            };
            for offset in 0..=request.window.last - request.window.first {
                if status.cancelled.load(Ordering::Relaxed) {
                    return;
                }
                if cache.pages.requested() != Some(request) {
                    continue 'cache;
                }
                let page = if request.window.reverse {
                    request.window.last - offset
                } else {
                    request.window.first + offset
                };
                if cache.pages.resident(page) {
                    continue;
                }
                cache.pages.begin_fill();
                let start = page * PAGE_FRAMES;
                let expected = (cache.pages.frames() - start).min(PAGE_FRAMES);
                let result = readers[cache.reader]
                    .wav
                    .read_frames(start, &mut pcm[..expected]);
                let Ok(frames) = result else {
                    status.failed.store(true, Ordering::Release);
                    return;
                };
                if frames != expected {
                    status.failed.store(true, Ordering::Release);
                    return;
                }
                if cache.pages.requested() != Some(request) {
                    continue 'cache;
                }
                cache
                    .pages
                    .publish(page, &pcm[..frames], request.synchronous);
                worked = true;
            }
            cache.pages.settle(request);
        }
        if !worked {
            thread::sleep(POLL);
        }
    }
}
