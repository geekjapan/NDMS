// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    fs::{self, File, Metadata},
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
};

use ndms_media::Audio;
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::{ProjectDocument, ProjectError, paths::SearchRoot};

/// Immutable decoded audio with a private, portable WAV copy prepared off the authoring thread.
#[derive(Clone, Debug)]
pub struct PreparedAudio {
    root: SearchRoot,
    path: PathBuf,
    audio: Arc<Audio>,
    channels: u16,
    info: Arc<OnceLock<PreparedAudioInfo>>,
    backing: Arc<Metadata>,
    _directory: Arc<tempfile::TempDir>,
}

/// Content metadata with the PCM fingerprint used by v39 bundle sample names.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PreparedAudioInfo {
    pub channels: u16,
    pub frames: usize,
    pub sample_rate: u32,
    pub digest: [u8; 32],
}

const MAX_VERIFIED_SAMPLE_FRAMES: usize = 16_000_000;

impl PreparedAudio {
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
            info: Arc::new(OnceLock::new()),
            backing: Arc::new(backing),
            _directory: Arc::new(directory),
        })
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
        self.check_backing()
    }
}

impl ProjectDocument {
    /// Attach only the exact private WAV grant supplied by a prepared asset.
    pub fn with_prepared_audio_asset(&self, asset: PreparedAudio) -> Result<Self, ProjectError> {
        asset.verify()?;
        let mut document = self.clone();
        document.keep_prepared_audio(asset);
        Ok(document)
    }

    fn keep_prepared_audio(&mut self, asset: PreparedAudio) {
        if !self.prepared_audio.contains_key(&asset.path) {
            self.sample_files.push(super::SampleFile {
                root: asset.root.clone(),
                path: asset.path.clone(),
                decoded: None,
            });
            self.prepared_audio.insert(asset.path.clone(), asset);
        }
    }

    /// Append one validated audio clip while trusting the worker-created asset capability.
    /// Existing rows and their validation warnings are preserved as-is.
    pub fn with_prepared_audio_clip(
        &self,
        track_index: usize,
        asset: PreparedAudio,
        beat: f64,
    ) -> Result<(Self, usize), ProjectError> {
        if !beat.is_finite() {
            return Err(ProjectError::InvalidManifest(
                "invalid clip placement".into(),
            ));
        }
        let mut result = self.clone();
        let track = Arc::make_mut(&mut result.manifest)["tracks"]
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
        Some(MAX_VERIFIED_SAMPLE_FRAMES as u64 * 2 * 4),
    )
    .map_err(|error| {
        ProjectError::InvalidManifest(format!("could not verify prepared sample: {error}"))
    })?;
    if audio.frames.is_empty() || audio.frames.len() > MAX_VERIFIED_SAMPLE_FRAMES {
        return Err(ProjectError::InvalidManifest(
            "prepared sample exceeds frame bounds".into(),
        ));
    }
    Ok(metadata(&audio, channels))
}

impl PreparedAudioInfo {
    /// Hash the decoded channels exactly as Nota v39 names sample files.
    pub fn from_pcm(audio: &Audio, channels: u16) -> Option<Self> {
        if !(1..=2).contains(&channels) {
            return None;
        }
        Some(metadata(audio, channels))
    }
}

fn metadata(audio: &Audio, channels: u16) -> PreparedAudioInfo {
    let mut digest = Sha256::new();
    digest.update(b"nota-sample-v1");
    digest.update(i32::from(channels).to_le_bytes());
    digest.update(audio.sample_rate.to_le_bytes());
    digest.update((audio.frames.len() as u64).to_le_bytes());
    #[cfg(target_endian = "little")]
    if channels == 2 {
        digest.update(audio.stereo_pcm_le());
        return PreparedAudioInfo {
            channels,
            frames: audio.frames.len(),
            sample_rate: audio.sample_rate,
            digest: digest.finalize().into(),
        };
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
    PreparedAudioInfo {
        channels,
        frames: audio.frames.len(),
        sample_rate: audio.sample_rate,
        digest: digest.finalize().into(),
    }
}
