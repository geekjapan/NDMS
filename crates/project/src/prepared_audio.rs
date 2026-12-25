// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use ndms_media::Audio;
use serde_json::json;

use crate::{ProjectDocument, ProjectError, paths::SearchRoot};

/// Immutable decoded audio with a private, portable WAV copy prepared off the authoring thread.
#[derive(Clone, Debug)]
pub struct PreparedAudio {
    root: SearchRoot,
    path: PathBuf,
    audio: Arc<Audio>,
    channels: u16,
    _directory: Arc<tempfile::TempDir>,
}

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
        Ok(Self {
            root,
            path,
            audio,
            channels,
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
}

impl ProjectDocument {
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
        if !result.prepared_audio.contains_key(&asset.path) {
            result
                .sample_files
                .push((asset.root.clone(), asset.path.clone()));
            result.prepared_audio.insert(asset.path.clone(), asset);
        }
        Ok((result, index))
    }

    pub fn prepared_audio(&self, path: &Path) -> Option<&PreparedAudio> {
        self.prepared_audio.get(path)
    }
}
