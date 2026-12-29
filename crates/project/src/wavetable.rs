// SPDX-License-Identifier: AGPL-3.0-only
// WAV layout follows Nota's AuroraTableWav.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{fs, io::Write, sync::Arc};

use sha2::{Digest, Sha256};

use crate::{
    ProjectDocument, ProjectError, SampleFile, SearchRoot, StagedAudioBacking, sample_reference,
};

const FRAME_BYTES: usize = 2048 * size_of::<f32>();
const RATE: u32 = 44100;
const CLM: &[u8] = b"<!>2048 00000000 wavetable (Nota)";

impl ProjectDocument {
    /// A history restore can keep a live track that was imported after the checkpoint.
    pub fn inherit_staged_wavetables(&mut self, source: &Self, instrument: &serde_json::Value) {
        let Some(entries) = instrument["wavetables"].as_array() else {
            return;
        };
        for entry in entries {
            let Some(reference) = entry["sample"].as_str() else {
                continue;
            };
            let path = std::path::Path::new(reference);
            if self.staged_wav(path).is_none()
                && let Some(grant) = source.sample_files.iter().find(|grant| {
                    grant.path == path
                        && grant.private_directory.is_some()
                        && grant.import.is_some()
                })
            {
                self.sample_files.push(grant.clone());
            }
        }
    }

    /// Keep an exact private WAV grant with this revision until the bundle writer adopts it.
    pub fn stage_wavetable(&mut self, pcm_le: &[u8]) -> Result<String, ProjectError> {
        if pcm_le.is_empty()
            || !pcm_le.len().is_multiple_of(FRAME_BYTES)
            || pcm_le.len() > 256 * FRAME_BYTES
            || pcm_le.chunks_exact(4).any(|bytes| {
                let sample = f32::from_le_bytes(bytes.try_into().unwrap());
                !sample.is_finite() || sample.abs() > f32::MAX / 65536.0
            })
        {
            return Err(ProjectError::InvalidManifest(
                "invalid Aurora table samples".into(),
            ));
        }
        let reference = sample_reference(&Sha256::digest(pcm_le).into());
        if let Some(grant) = self
            .sample_files
            .iter()
            .find(|grant| grant.private_directory.is_some() && grant.path.ends_with(&reference))
        {
            let path = grant
                .path
                .to_str()
                .ok_or_else(|| ProjectError::UnsafeReference(grant.path.clone()))?;
            self.resolve_sample(path)?;
            return Ok(path.to_owned());
        }

        let directory =
            tempfile::tempdir().map_err(|error| ProjectError::io(&std::env::temp_dir(), error))?;
        let root = SearchRoot::new(directory.path())?;
        let path = root.path().join(reference);
        let name = path
            .to_str()
            .ok_or_else(|| ProjectError::UnsafeReference(path.clone()))?
            .to_owned();
        fs::create_dir(root.path().join("samples"))
            .map_err(|error| ProjectError::io(&path, error))?;
        let mut file =
            fs::File::create_new(&path).map_err(|error| ProjectError::io(&path, error))?;
        write_wav(&mut file, pcm_le).map_err(|error| ProjectError::io(&path, error))?;
        drop(file);
        let (identity, _) = StagedAudioBacking::open(path.clone())?;
        self.sample_files.push(SampleFile {
            root,
            path,
            decoded: None,
            disk: None,
            private_directory: Some(Arc::new(directory)),
            import: Some(Arc::new(identity)),
        });
        Ok(name)
    }
}

fn write_wav(file: &mut fs::File, pcm: &[u8]) -> std::io::Result<()> {
    let data_size = pcm.len() as u32;
    let riff_size = 36 + 8 + CLM.len().next_multiple_of(2) as u32 + data_size;
    let mut header = Vec::with_capacity(86);
    header.extend(b"RIFF");
    header.extend(riff_size.to_le_bytes());
    header.extend(b"WAVEfmt ");
    header.extend(16_u32.to_le_bytes());
    header.extend(3_u16.to_le_bytes());
    header.extend(1_u16.to_le_bytes());
    header.extend(RATE.to_le_bytes());
    header.extend((RATE * 4).to_le_bytes());
    header.extend(4_u16.to_le_bytes());
    header.extend(32_u16.to_le_bytes());
    header.extend(b"clm ");
    header.extend((CLM.len() as u32).to_le_bytes());
    header.extend(CLM);
    if !CLM.len().is_multiple_of(2) {
        header.push(0);
    }
    header.extend(b"data");
    header.extend(data_size.to_le_bytes());
    file.write_all(&header)?;
    file.write_all(pcm)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wavetable_grant_is_shared_only_by_revisions_holding_the_asset() {
        let original = ProjectDocument::new();
        let mut edited = original.clone();
        let samples = vec![0.25_f32; 2048];
        let bytes = samples
            .iter()
            .flat_map(|s| s.to_le_bytes())
            .collect::<Vec<_>>();
        let reference = edited.stage_wavetable(&bytes).unwrap();
        assert_eq!(edited.stage_wavetable(&bytes).unwrap(), reference);
        assert!(original.resolve_sample(&reference).is_err());
        let revision = edited.clone();
        drop(edited);
        let path = revision.resolve_sample(&reference).unwrap();
        let (audio, channels) = ndms_media::Audio::read_with_channels(&path).unwrap();
        assert_eq!((audio.sample_rate, channels), (44100, 1));
        assert_eq!(audio.frames, vec![[0.25; 2]; 2048]);
        fs::write(&path, b"changed").unwrap();
        assert!(revision.resolve_sample(&reference).is_err());
        drop(revision);
        assert!(!path.exists());
    }
}
