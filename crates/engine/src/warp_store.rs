// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError, Weak},
    time::SystemTime,
};

use ndms_clip::{ClipError, LONG_WARP_FRAMES, WarpCache, WarpInputs, WarpPcm, WarpRequest};
use ndms_media::{Audio, DiskAudio};

use crate::{WarpCacheProvider, WarpClipId};

/// Stretched clip audio shared by the graphs that a host prepares for its songs. Every edit makes
/// a new graph, and only clips whose stretch changed are stretched again (`reuseWarpCache`,
/// ClipWarpOps.cpp:127). The store keeps the audio of the newest graph. Older audio lasts as long
/// as a graph that plays it.
#[derive(Clone)]
pub struct WarpStore {
    shared: Arc<Mutex<Shared>>,
    memory_frames: u64,
    stretches: bool,
}

#[derive(Default)]
struct Shared {
    entries: Vec<Entry>,
    newest: Vec<Arc<WarpPcm>>,
}

struct Entry {
    source: SourceId,
    inputs: WarpInputs,
    pcm: Weak<WarpPcm>,
}

/// The audio a clip was stretched from, without keeping it loaded.
#[derive(Clone)]
pub(crate) enum SourceId {
    Decoded(Weak<Audio>),
    Open(Weak<DiskAudio>),
    File {
        path: PathBuf,
        modified: Option<SystemTime>,
        length: u64,
        node: (u64, u64),
    },
}

impl SourceId {
    /// Identify a file before reading it, so that a later change to the file gives a new identity.
    pub(crate) fn file(path: &Path) -> std::io::Result<Self> {
        let metadata = std::fs::metadata(path)?;
        #[cfg(unix)]
        let node = {
            use std::os::unix::fs::MetadataExt;
            (metadata.dev(), metadata.ino())
        };
        #[cfg(not(unix))]
        let node = (0, 0);
        Ok(Self::File {
            path: path.to_owned(),
            modified: metadata.modified().ok(),
            length: metadata.len(),
            node,
        })
    }
}

impl PartialEq for SourceId {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Decoded(a), Self::Decoded(b)) => a.ptr_eq(b),
            (Self::Open(a), Self::Open(b)) => a.ptr_eq(b),
            (
                Self::File {
                    path,
                    modified: Some(modified),
                    length,
                    node,
                },
                Self::File {
                    path: other_path,
                    modified: Some(other_modified),
                    length: other_length,
                    node: other_node,
                },
            ) => {
                (path, modified, length, node)
                    == (other_path, other_modified, other_length, other_node)
            }
            _ => false,
        }
    }
}

impl Default for WarpStore {
    fn default() -> Self {
        Self::with_memory_frames(LONG_WARP_FRAMES)
    }
}

impl WarpStore {
    /// Play stretched audio beyond this many frames from disk.
    #[doc(hidden)]
    pub fn with_memory_frames(memory_frames: u64) -> Self {
        Self {
            shared: Arc::default(),
            memory_frames,
            stretches: true,
        }
    }

    /// For a graph that is only checked. Its warped clips have their length but no audio.
    pub fn unheard() -> Self {
        Self {
            stretches: false,
            ..Self::default()
        }
    }

    fn find(&self, source: &SourceId, inputs: &WarpInputs) -> Option<Arc<WarpPcm>> {
        let mut shared = self.shared.lock().unwrap_or_else(PoisonError::into_inner);
        shared.entries.retain(|entry| entry.pcm.strong_count() > 0);
        shared
            .entries
            .iter()
            .filter(|entry| entry.source == *source && entry.inputs == *inputs)
            .find_map(|entry| entry.pcm.upgrade())
    }
}

/// The warps of one graph under preparation.
pub(crate) struct WarpBuild {
    store: WarpStore,
    used: Vec<Arc<WarpPcm>>,
    /// Keep the song playable when there is no room for a clip's stretch.
    live: bool,
    pub(crate) silent: Vec<String>,
}

impl WarpBuild {
    pub(crate) fn new(store: WarpStore, live: bool) -> Self {
        Self {
            store,
            used: Vec::new(),
            live,
            silent: Vec::new(),
        }
    }

    fn cache(
        &mut self,
        source: &SourceId,
        location: &str,
        has_streams: bool,
        request: WarpRequest,
    ) -> Result<Option<WarpCache>, ClipError> {
        if !self.store.stretches {
            request.validate_stretch_pitch()?;
            return Ok(Some(WarpCache::new(None, None)));
        }
        if request.plays_directly() {
            return Ok(None);
        }
        match self.pcm(source, has_streams, request) {
            Ok(pcm) => {
                self.used.push(Arc::clone(&pcm));
                Ok(Some(WarpCache::installed(pcm)))
            }
            Err(ClipError::Storage(reason)) if self.live => {
                self.silent
                    .push(format!("{location} does not sound: {reason}"));
                // An empty cache plays silence.
                Ok(Some(WarpCache::new(None, None)))
            }
            Err(error) => Err(error),
        }
    }

    fn pcm(
        &self,
        source: &SourceId,
        has_streams: bool,
        request: WarpRequest,
    ) -> Result<Arc<WarpPcm>, ClipError> {
        let long = request.frames() > self.store.memory_frames;
        if long && !has_streams {
            return Err(ClipError::Storage(
                "too many clips play from disk at once".into(),
            ));
        }
        if let Some(pcm) = self.store.find(source, request.inputs()) {
            return Ok(pcm);
        }
        let inputs = request.inputs().clone();
        let work = if long {
            if !has_disk_room(request.frames()) {
                return Err(ClipError::Storage(
                    "not enough disk space for the warped audio".into(),
                ));
            }
            request.start_on_disk()
        } else {
            request.start()
        };
        let pcm = work?.complete()?;
        let mut shared = self
            .store
            .shared
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        shared.entries.push(Entry {
            source: source.clone(),
            inputs,
            pcm: Arc::downgrade(&pcm),
        });
        Ok(pcm)
    }
}

/// A damaged song can ask for any length, so check before writing. Leave some space for recordings.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[allow(clippy::unnecessary_cast)] // The field types differ by system.
fn has_disk_room(frames: u64) -> bool {
    use std::os::unix::ffi::OsStrExt;

    const SPARE_BYTES: u64 = 1 << 30;
    let Ok(folder) = std::ffi::CString::new(std::env::temp_dir().as_os_str().as_bytes()) else {
        return false;
    };
    let mut disk = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: the path ends in NUL, and the call fills the structure when it returns zero.
    let disk = unsafe {
        if libc::statvfs(folder.as_ptr(), disk.as_mut_ptr()) != 0 {
            return false;
        }
        disk.assume_init()
    };
    let free = (disk.f_bavail as u64).saturating_mul(disk.f_frsize as u64);
    frames.saturating_mul(8).saturating_add(SPARE_BYTES) <= free
}

/// The file takes its space when it is created.
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn has_disk_room(_: u64) -> bool {
    true
}

impl Drop for WarpBuild {
    fn drop(&mut self) {
        // The next edit can arrive before this graph is installed, or replace one that failed.
        self.store
            .shared
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .newest = std::mem::take(&mut self.used);
    }
}

/// Where a graph under preparation gets its stretched clips from.
pub(crate) enum Warps<'a> {
    Host(&'a mut dyn WarpCacheProvider),
    Store(WarpBuild),
}

/// The clip that asks for a warp.
pub(crate) struct WarpClip<'a> {
    pub(crate) id: WarpClipId,
    pub(crate) location: &'a str,
    pub(crate) path: &'a Path,
    pub(crate) source: &'a SourceId,
    /// Whether the graph can still read another clip from disk.
    pub(crate) has_streams: bool,
}

impl Warps<'_> {
    pub(crate) fn cache(
        &mut self,
        clip: &WarpClip<'_>,
        request: WarpRequest,
    ) -> Result<Option<WarpCache>, ClipError> {
        match self {
            Self::Host(provider) => provider.cache(clip.id, clip.path, request),
            Self::Store(build) => {
                build.cache(clip.source, clip.location, clip.has_streams, request)
            }
        }
    }

    pub(crate) fn into_silent(self) -> Vec<String> {
        match self {
            Self::Host(_) => Vec::new(),
            Self::Store(mut build) => std::mem::take(&mut build.silent),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{LiveSources, Renderer, StreamingPolicy};
    use ndms_project::ProjectDocument;
    use serde_json::{Value, json};

    struct Song {
        folder: tempfile::TempDir,
        clips: Vec<Value>,
    }

    impl Song {
        fn new(clips: usize) -> Self {
            let folder = tempfile::tempdir().unwrap();
            let song = Self {
                folder,
                clips: vec![
                    json!({
                        "sample": "tone.wav", "startBeat": 0.0, "lengthFrames": 24_000,
                        "warpEnabled": 1, "warpMode": 3, "warpBeats": 2.0,
                        "warpMarkers": [{"src": 0, "beat": 0.0}, {"src": 24_000, "beat": 2.0}]
                    });
                    clips
                ],
            };
            song.write_tone(0.05);
            song
        }

        fn write_tone(&self, step: f32) {
            // A new file, as an editor or a relink writes it.
            let new = self.folder.path().join("new.wav");
            Audio {
                sample_rate: 48_000,
                frames: (0..24_000)
                    .map(|i| [(i as f32 * step).sin() * 0.5; 2])
                    .collect(),
            }
            .write_wav(&new)
            .unwrap();
            std::fs::rename(new, self.folder.path().join("tone.wav")).unwrap();
        }

        fn graph(&self, store: &WarpStore) -> Renderer {
            let mut manifest = ProjectDocument::new().manifest().clone();
            manifest["tracks"] = json!([{"type": 0, "audioClips": self.clips}]);
            std::fs::write(
                self.folder.path().join("project.json"),
                manifest.to_string(),
            )
            .unwrap();
            Renderer::prepare_with_mosaic_loading(
                &ProjectDocument::open(self.folder.path()).unwrap(),
                48_000,
                #[cfg(any(
                    unix,
                    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
                ))]
                Vec::new(),
                &Default::default(),
                StreamingPolicy::Memory,
                LiveSources {
                    mosaic: None,
                    warps: Some(store),
                },
            )
            .unwrap()
        }
    }

    /// The address of every stretch that is still alive.
    fn stretches(store: &WarpStore) -> Vec<*const WarpPcm> {
        let shared = store.shared.lock().unwrap();
        shared
            .entries
            .iter()
            .filter(|entry| entry.pcm.strong_count() > 0)
            .map(|entry| entry.pcm.as_ptr())
            .collect()
    }

    #[test]
    fn f0945_a_new_graph_stretches_only_the_clips_that_changed() {
        for store in [WarpStore::default(), WarpStore::with_memory_frames(1000)] {
            let mut song = Song::new(2);
            song.clips[1]["pitchSemitones"] = json!(2.0);
            let playing = song.graph(&store);
            let first = stretches(&store);
            assert_eq!(first.len(), 2);

            // Edits outside the stretch, and a clip that repeats it elsewhere.
            song.clips[0]["gain"] = json!(0.5);
            song.clips[0]["startBeat"] = json!(3.0);
            song.clips.push(song.clips[1].clone());
            song.clips[2]["startBeat"] = json!(8.0);
            let edited = song.graph(&store);
            assert_eq!(stretches(&store), first);

            song.clips[0]["pitchSemitones"] = json!(1.0);
            let pitched = song.graph(&store);
            let next = stretches(&store);
            assert_eq!(next.len(), 3);
            assert_eq!(next[..2], first);

            // The old stretch goes with the last graph that plays it.
            drop((playing, edited));
            assert_eq!(stretches(&store), next[1..]);
            // The newest one waits for the next edit even without its graph.
            drop(pitched);
            let again = song.graph(&store);
            assert_eq!(stretches(&store), next[1..]);

            song.clips.clear();
            drop((again, song.graph(&store)));
            assert!(stretches(&store).is_empty());
        }
    }

    #[test]
    fn f0945_a_replaced_file_or_rate_is_stretched_again() {
        let store = WarpStore::default();
        let song = Song::new(1);
        let mut old = song.graph(&store);
        song.write_tone(0.02);
        let mut new = song.graph(&store);
        assert_eq!(stretches(&store).len(), 2);
        assert_ne!(
            old.render(8000, 512).unwrap().frames,
            new.render(8000, 512).unwrap().frames
        );
    }

    #[test]
    fn f0945_a_clip_without_room_for_its_stretch_is_silent_and_named() {
        // Neither memory nor a disk holds this much, so nothing is written.
        for limit in [u64::MAX, 1000] {
            let store = WarpStore::with_memory_frames(limit);
            let mut song = Song::new(2);
            song.clips[0]["warpBeats"] = json!(1e11);
            song.clips[0]["warpMarkers"][1]["beat"] = json!(1e11);
            let mut graph = song.graph(&store);
            let [silent] = graph.silent_clips() else {
                panic!("{:?}", graph.silent_clips());
            };
            assert!(
                silent.starts_with("Track 1, audio clip 1 does not sound: not enough"),
                "{silent}"
            );
            // The other clip plays as if it were alone.
            let actual = graph.render(48_000, 512).unwrap().frames;
            song.clips.remove(0);
            let mut alone = song.graph(&store);
            assert!(alone.silent_clips().is_empty());
            assert_eq!(actual, alone.render(48_000, 512).unwrap().frames);
            assert!(actual.iter().any(|frame| frame[0].abs() > 0.05));
        }
    }

    #[test]
    fn f0945_an_export_never_leaves_a_clip_out() {
        let mut song = Song::new(1);
        song.clips[0]["warpBeats"] = json!(1e11);
        song.clips[0]["warpMarkers"][1]["beat"] = json!(1e11);
        song.graph(&WarpStore::default());
        let doc = ProjectDocument::open(song.folder.path()).unwrap();
        let error = Renderer::prepare(&doc, 48_000).unwrap_err().to_string();
        assert!(
            error.starts_with("Track 1, audio clip 1 cannot be stretched: not enough"),
            "{error}"
        );
    }
}
