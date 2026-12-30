// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    fs::{self, File, Metadata},
    io::{self, Seek},
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
};

use ndms_media::{Audio, DiskAudio, WavReader};
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::{ProjectDocument, ProjectError, StagedAudioBacking, paths::SearchRoot};

/// Immutable decoded audio with a private, portable WAV copy prepared off the authoring thread.
#[derive(Clone, Debug)]
pub struct PreparedAudio {
    root: SearchRoot,
    path: PathBuf,
    audio: Arc<Audio>,
    channels: u16,
    chamber: Option<ChamberSource>,
    info: Arc<OnceLock<PreparedAudioInfo>>,
    backing: Arc<Metadata>,
    _directory: Arc<tempfile::TempDir>,
}

/// What a prepared pair leaves out of a source with more than two channels.
#[derive(Clone, Debug)]
struct ChamberSource {
    channels: u16,
    right_input: Option<Box<PreparedAudio>>,
}

/// Private staged WAV with no retained decoded PCM.
#[derive(Debug, Clone)]
pub struct StreamedAudio {
    root: SearchRoot,
    path: PathBuf,
    source: Arc<DiskAudio>,
    backing: Arc<StagedAudioBacking>,
    _directory: Arc<tempfile::TempDir>,
}

impl StreamedAudio {
    pub fn stage_wav(mut file: File) -> Result<Self, ProjectError> {
        Self::stage_wav_with(|staged| {
            file.rewind()
                .and_then(|_| io::copy(&mut file, staged))
                .map_err(|error| ProjectError::io(Path::new("import.wav"), error))?;
            Ok(())
        })
    }

    /// Keep a generated WAV private until its writer and the layout check both succeed.
    pub fn stage_wav_with<E: From<ProjectError>>(
        write: impl FnOnce(&mut File) -> Result<(), E>,
    ) -> Result<Self, E> {
        let directory =
            tempfile::tempdir().map_err(|error| ProjectError::io(&std::env::temp_dir(), error))?;
        let root = SearchRoot::new(directory.path())?;
        let path = root.path().join("import.wav");
        let mut staged = File::options()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|error| ProjectError::io(&path, error))?;
        write(&mut staged)?;
        drop(staged);
        Self::from_private_file(root, path, Arc::new(directory)).map_err(Into::into)
    }

    fn from_private_file(
        root: SearchRoot,
        path: PathBuf,
        directory: Arc<tempfile::TempDir>,
    ) -> Result<Self, ProjectError> {
        let (backing, file) = StagedAudioBacking::open(path.clone())?;
        let reader = WavReader::open(file)
            .map_err(|error| ProjectError::InvalidManifest(error.to_string()))?;
        Ok(Self {
            root,
            path,
            source: Arc::new(DiskAudio::new(reader)),
            backing: Arc::new(backing),
            _directory: directory,
        })
    }

    pub fn check_backing(&self) -> Result<(), ProjectError> {
        self.backing.check_backing()
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn source(&self) -> &Arc<DiskAudio> {
        &self.source
    }

    /// Compute the bundle reference from the private WAV, independent of its filename.
    pub fn sample_reference(&self) -> Result<String, ProjectError> {
        let info = PreparedAudioInfo::from_disk(self.source(), None)?;
        Ok(crate::sample_reference(&info.digest))
    }

    pub fn decode(&self) -> Result<PreparedAudio, ProjectError> {
        let count = self.source.frames;
        let mut frames = Vec::new();
        frames.try_reserve_exact(count).map_err(|_| {
            ProjectError::InvalidManifest("audio import exceeds the resident frame limit".into())
        })?;
        frames.resize(count, [0.0; 2]);
        let read = self
            .source
            .read_frames(0, &mut frames)
            .map_err(|error| ProjectError::InvalidManifest(error.to_string()))?;
        if read != count {
            return Err(ProjectError::InvalidManifest(
                "incomplete WAV import".into(),
            ));
        }
        let audio = Arc::new(Audio {
            sample_rate: self.source.sample_rate,
            frames,
        });
        let backing = fs::symlink_metadata(&self.path)
            .map_err(|error| ProjectError::io(&self.path, error))?;
        Ok(PreparedAudio {
            root: self.root.clone(),
            path: self.path.clone(),
            audio,
            channels: self.source.channels,
            chamber: None,
            info: Arc::new(OnceLock::new()),
            backing: Arc::new(backing),
            _directory: Arc::clone(&self._directory),
        })
    }
}

/// A private staged WAV with neither PCM nor an open file, for instruments of many samples.
#[derive(Clone, Debug)]
pub struct StagedWav {
    root: SearchRoot,
    path: PathBuf,
    frames: usize,
    backing: Arc<StagedAudioBacking>,
    _directory: Arc<tempfile::TempDir>,
}

impl From<StreamedAudio> for StagedWav {
    fn from(audio: StreamedAudio) -> Self {
        Self {
            root: audio.root,
            path: audio.path,
            frames: audio.source.frames,
            backing: audio.backing,
            _directory: audio._directory,
        }
    }
}

impl StagedWav {
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn frames(&self) -> usize {
        self.frames
    }

    pub fn check_backing(&self) -> Result<(), ProjectError> {
        self.backing.check_backing()
    }
}

/// Content metadata with the PCM fingerprint used by v39 bundle sample names.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PreparedAudioInfo {
    pub channels: u16,
    pub frames: usize,
    pub sample_rate: u32,
    pub digest: [u8; 32],
}

impl PreparedAudio {
    /// Maximum source length that can be verified as a prepared asset.
    pub const MAX_VERIFIED_FRAMES: usize = 16_000_000;

    /// Create a private backing WAV. Call this on the import worker before publishing completion.
    pub fn stage(audio: Arc<Audio>, channels: u16) -> Result<Self, ProjectError> {
        if audio.sample_rate == 0
            || audio.frames.is_empty()
            || !(1..=2).contains(&channels)
            || audio
                .frames
                .iter()
                .flatten()
                .any(|sample| !sample.is_finite())
            || (channels == 1
                && audio
                    .frames
                    .iter()
                    .any(|frame| frame[0].to_bits() != frame[1].to_bits()))
        {
            return Err(ProjectError::InvalidManifest(
                "invalid decoded audio".into(),
            ));
        }
        let directory =
            tempfile::tempdir().map_err(|error| ProjectError::io(&std::env::temp_dir(), error))?;
        let root = SearchRoot::new(directory.path())?;
        let name = Path::new("import.wav");
        let path = root.path().join(name);
        audio
            .write_wav_with_channels(&path, channels)
            .map_err(|error| {
                ProjectError::InvalidManifest(format!("could not stage decoded audio: {error}"))
            })?;
        let path = root.resolve(name)?;
        if path.to_str().is_none() {
            return Err(ProjectError::UnsafeReference(path));
        }
        let backing =
            fs::symlink_metadata(&path).map_err(|error| ProjectError::io(&path, error))?;
        Ok(Self {
            root,
            path,
            audio,
            channels,
            chamber: None,
            info: Arc::new(OnceLock::new()),
            backing: Arc::new(backing),
            _directory: Arc::new(directory),
        })
    }

    /// Stage a decoded Chamber source, with both stereo pairs under the same edit capability.
    ///
    /// `channels` is the channel count of the file. A source with three channels keeps its first
    /// two, and one with more than four keeps its first four. Only a Chamber accepts more than two.
    pub fn stage_chamber_ir(
        audio: Arc<Audio>,
        channels: u16,
        right_input: Option<Arc<Audio>>,
    ) -> Result<Self, ProjectError> {
        if channels <= 2 && right_input.is_none() {
            return Self::stage(audio, channels);
        }
        let right_input = match right_input {
            None if channels == 3 => None,
            Some(right)
                if channels >= 4
                    && audio.sample_rate == right.sample_rate
                    && audio.frames.len() == right.frames.len()
                    && audio.frames.len() <= Self::MAX_VERIFIED_FRAMES / 2 =>
            {
                Some(Box::new(Self::stage(right, 2)?))
            }
            _ => {
                return Err(ProjectError::InvalidManifest(
                    "invalid multichannel Chamber audio".into(),
                ));
            }
        };
        let mut asset = Self::stage(audio, 2)?;
        asset.chamber = Some(ChamberSource {
            channels,
            right_input,
        });
        Ok(asset)
    }

    fn right_input(&self) -> Option<&Self> {
        self.chamber.as_ref()?.right_input.as_deref()
    }

    pub fn chamber_right_input(&self) -> Option<&Audio> {
        self.right_input().map(|input| input.audio.as_ref())
    }

    /// Channel count of the source. Above two, only a Chamber accepts the audio.
    pub fn source_channels(&self) -> u16 {
        self.chamber
            .as_ref()
            .map_or(self.channels, |source| source.channels)
    }

    fn require_mono_or_stereo(&self) -> Result<(), ProjectError> {
        if self.chamber.is_some() {
            return Err(ProjectError::InvalidManifest(
                "audio with more than two channels requires a Chamber device".into(),
            ));
        }
        Ok(())
    }

    pub fn streamed(&self) -> Result<StreamedAudio, ProjectError> {
        self.require_mono_or_stereo()?;
        self.check_backing()?;
        let staged = StreamedAudio::from_private_file(
            self.root.clone(),
            self.path.clone(),
            Arc::clone(&self._directory),
        )?;
        self.check_backing()?;
        Ok(staged)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn audio(&self) -> &Arc<Audio> {
        &self.audio
    }

    pub fn channels(&self) -> u16 {
        self.channels
    }

    pub fn info(&self) -> PreparedAudioInfo {
        *self
            .info
            .get_or_init(|| metadata(&self.audio, self.channels))
    }

    /// Check the exact worker-created backing file without opening or decoding audio.
    pub fn check_backing(&self) -> Result<(), ProjectError> {
        let failure = |error| ProjectError::io(&self.path, error);
        let actual = fs::symlink_metadata(&self.path).map_err(failure)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if (
                actual.dev(),
                actual.ino(),
                actual.ctime(),
                actual.ctime_nsec(),
            ) != (
                self.backing.dev(),
                self.backing.ino(),
                self.backing.ctime(),
                self.backing.ctime_nsec(),
            ) {
                return Err(ProjectError::UnsafeReference(self.path.clone()));
            }
        }
        if !actual.is_file()
            || actual.len() != self.backing.len()
            || actual.modified().map_err(failure)? != self.backing.modified().map_err(failure)?
        {
            return Err(ProjectError::UnsafeReference(self.path.clone()));
        }
        if let Some(right) = self.right_input() {
            right.check_backing()?;
        }
        Ok(())
    }

    /// Deeply verify the private backing off the authoring thread.
    pub fn verify(&self) -> Result<(), ProjectError> {
        self.check_backing()?;
        let path = self
            .root
            .resolve_absolute(&self.path)
            .ok_or_else(|| ProjectError::UnsafeReference(self.path.clone()))??;
        if path != self.path || read_info(&path)? != self.info() {
            return Err(ProjectError::UnsafeReference(self.path.clone()));
        }
        if let Some(right) = self.right_input() {
            right.verify()?;
        }
        self.check_backing()
    }
}

impl ProjectDocument {
    /// Attach only the exact private WAV grant supplied by a prepared asset.
    pub fn with_prepared_audio_asset(&self, asset: PreparedAudio) -> Result<Self, ProjectError> {
        asset.require_mono_or_stereo()?;
        asset.verify()?;
        let mut document = self.clone();
        document.keep_prepared_audio(asset);
        Ok(document)
    }

    /// Drop only unused grants introduced by the current edit.
    pub fn prune_prepared_audio(
        &mut self,
        manifest: &serde_json::Value,
        mut introduced: std::collections::BTreeSet<String>,
    ) {
        // One pass over the project, however many samples the edit introduced. Only values name a
        // sample. A key does not.
        fn keep_named(value: &serde_json::Value, unused: &mut std::collections::BTreeSet<String>) {
            match value {
                serde_json::Value::String(reference) => {
                    unused.remove(reference);
                }
                serde_json::Value::Object(entries) => {
                    entries.values().for_each(|value| keep_named(value, unused));
                }
                serde_json::Value::Array(entries) => {
                    entries.iter().for_each(|value| keep_named(value, unused));
                }
                _ => {}
            }
        }

        keep_named(manifest, &mut introduced);
        let unused: std::collections::BTreeSet<_> = introduced.iter().map(Path::new).collect();
        if !unused.is_empty() {
            self.prepared_audio
                .retain(|path, _| !unused.contains(path.as_path()));
            self.sample_files
                .retain(|entry| !unused.contains(entry.path.as_path()));
        }
    }

    fn keep_prepared_audio(&mut self, asset: PreparedAudio) {
        if !self.prepared_audio.contains_key(&asset.path) {
            self.sample_files.push(super::SampleFile {
                root: asset.root.clone(),
                path: asset.path.clone(),
                decoded: None,
                disk: None,
                import: None,
                private_directory: None,
            });
            self.prepared_audio.insert(asset.path.clone(), asset);
        }
    }

    /// Grant a private staged WAV and retain its directory for portable saves.
    pub fn with_staged_streamed_audio(&self, asset: StreamedAudio) -> Self {
        let mut document = self.clone();
        if !document
            .sample_files
            .iter()
            .any(|entry| entry.path == asset.path)
        {
            document.sample_files.push(super::SampleFile {
                root: asset.root.clone(),
                path: asset.path.clone(),
                decoded: None,
                disk: Some(Arc::clone(&asset.source)),
                import: Some(asset.backing),
                private_directory: Some(asset._directory),
            });
        }
        document
    }

    /// Grant private staged WAVs, which are opened again for each use.
    pub fn with_staged_wavs<'a>(&self, assets: impl IntoIterator<Item = &'a StagedWav>) -> Self {
        let mut document = self.clone();
        let mut known: std::collections::BTreeSet<PathBuf> = document
            .sample_files
            .iter()
            .map(|entry| entry.path.clone())
            .collect();
        for asset in assets {
            if known.insert(asset.path.clone()) {
                document.sample_files.push(super::SampleFile {
                    root: asset.root.clone(),
                    path: asset.path.clone(),
                    decoded: None,
                    disk: None,
                    import: Some(Arc::clone(&asset.backing)),
                    private_directory: Some(Arc::clone(&asset._directory)),
                });
            }
        }
        document
    }

    /// Append one validated audio clip while trusting the worker-created asset capability.
    /// Existing rows and their validation warnings are preserved as-is.
    pub fn with_prepared_audio_clip(
        &self,
        track_index: usize,
        asset: PreparedAudio,
        beat: f64,
    ) -> Result<(Self, usize), ProjectError> {
        asset.require_mono_or_stereo()?;
        if !beat.is_finite() {
            return Err(ProjectError::InvalidManifest(
                "invalid clip placement".into(),
            ));
        }
        let mut result = self.clone();
        let track = Arc::make_mut(result.manifest.ready())["tracks"]
            .get_mut(track_index)
            .filter(|track| track["type"].as_i64() == Some(0))
            .ok_or_else(|| ProjectError::InvalidManifest("expected an audio track".into()))?;
        let clips = &mut track["audioClips"];
        if clips.is_null() {
            *clips = json!([]);
        }
        let clips = clips
            .as_array_mut()
            .ok_or_else(|| ProjectError::InvalidManifest("invalid arrangement clips".into()))?;
        let index = clips.len();
        clips.push(json!({
            "sample": asset.path,
            "startBeat": beat,
            "active": true
        }));
        result.keep_prepared_audio(asset);
        Ok((result, index))
    }

    pub fn prepared_audio(&self, path: &Path) -> Option<&PreparedAudio> {
        self.prepared_audio.get(path)
    }
}

fn read_info(path: &Path) -> Result<PreparedAudioInfo, ProjectError> {
    let file = File::open(path).map_err(|error| ProjectError::io(path, error))?;
    let (audio, channels) = Audio::read_wav_file_with_decoded_limit(
        &file,
        Some(PreparedAudio::MAX_VERIFIED_FRAMES as u64 * 2 * 4),
    )
    .map_err(|error| {
        ProjectError::InvalidManifest(format!("could not verify prepared sample: {error}"))
    })?;
    if audio.frames.is_empty() || audio.frames.len() > PreparedAudio::MAX_VERIFIED_FRAMES {
        return Err(ProjectError::InvalidManifest(
            "prepared sample exceeds frame bounds".into(),
        ));
    }
    Ok(metadata(&audio, channels))
}

impl PreparedAudioInfo {
    /// Hash blocks in v39 order and optionally write the same frames as a float WAV.
    pub fn from_disk(
        source: &DiskAudio,
        mut output: Option<&mut File>,
    ) -> Result<Self, ProjectError> {
        if source.frames == 0 {
            return Err(ProjectError::InvalidManifest("empty sample".into()));
        }
        if let Some(output) = &mut output {
            Audio::write_wav_header(output, source.sample_rate, source.frames, source.channels)
                .map_err(|error| ProjectError::InvalidManifest(error.to_string()))?;
        }
        let mut digest = sample_digest(source.channels, source.sample_rate, source.frames);
        let mut block = Audio {
            sample_rate: source.sample_rate,
            frames: vec![[0.0; 2]; source.frames.min(4096)],
        };
        let mut offset = 0;
        while offset < source.frames {
            block.frames.truncate(source.frames - offset);
            let read = source
                .read_frames(offset, &mut block.frames)
                .map_err(|error| ProjectError::InvalidManifest(error.to_string()))?;
            if read != block.frames.len() {
                return Err(ProjectError::InvalidManifest("truncated WAV".into()));
            }
            hash_pcm(&mut digest, &block, source.channels);
            if let Some(output) = &mut output {
                block
                    .write_wav_pcm(output, source.channels)
                    .map_err(|error| ProjectError::InvalidManifest(error.to_string()))?;
            }
            offset += read;
        }
        Ok(Self {
            channels: source.channels,
            sample_rate: source.sample_rate,
            frames: source.frames,
            digest: digest.finalize().into(),
        })
    }

    /// Hash the decoded channels exactly as Nota v39 names sample files.
    pub fn from_pcm(audio: &Audio, channels: u16) -> Option<Self> {
        if !(1..=2).contains(&channels) {
            return None;
        }
        Some(metadata(audio, channels))
    }
}

fn sample_digest(channels: u16, rate: u32, frames: usize) -> Sha256 {
    let mut digest = Sha256::new();
    digest.update(b"nota-sample-v1");
    digest.update(i32::from(channels).to_le_bytes());
    digest.update(rate.to_le_bytes());
    digest.update((frames as u64).to_le_bytes());
    digest
}

fn hash_pcm(digest: &mut Sha256, audio: &Audio, channels: u16) {
    #[cfg(target_endian = "little")]
    if channels == 2 {
        digest.update(audio.stereo_pcm_le());
        return;
    }
    let width = usize::from(channels) * 4;
    let mut bytes = [0_u8; 8192];
    for frames in audio.frames.chunks(bytes.len() / width) {
        for (value, dst) in frames
            .iter()
            .flat_map(|frame| &frame[..usize::from(channels)])
            .zip(bytes.chunks_exact_mut(4))
        {
            dst.copy_from_slice(&value.to_le_bytes());
        }
        digest.update(&bytes[..frames.len() * width]);
    }
}

fn metadata(audio: &Audio, channels: u16) -> PreparedAudioInfo {
    let mut digest = sample_digest(channels, audio.sample_rate, audio.frames.len());
    hash_pcm(&mut digest, audio, channels);
    PreparedAudioInfo {
        channels,
        frames: audio.frames.len(),
        sample_rate: audio.sample_rate,
        digest: digest.finalize().into(),
    }
}
