// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Seek};
use std::path::{Path, PathBuf};

use ndms_media::{Audio, DiskAudio, WavReader};
use ndms_project::{PreparedAudioInfo, ProjectDocument};
use serde_json::Value;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::SaveError;
use crate::filesystem::{Stage, relative_asset_path};

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
enum Asset {
    Sample,
    Wavetable(TableScope),
    State,
}

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
enum TableScope {
    Other,
    Aurora,
    AuroraTable(u64),
}

impl Asset {
    fn content_name(self, digest: &[u8; 32]) -> String {
        match self {
            Self::Sample | Self::Wavetable(_) => ndms_project::sample_reference(digest),
            Self::State => ndms_project::plugin_state_reference(digest),
        }
    }

    fn read(self, path: &Path, stage: Option<&Path>) -> Result<Content, SaveError> {
        let input = File::open(path).map_err(|error| SaveError::io(path, error))?;
        if self == Self::Sample
            && let Some(sample) = Content::large_wav(path, &input, stage)?
        {
            return Ok(sample);
        }
        self.read_file(path, &input)
    }

    fn read_file(self, path: &Path, input: &File) -> Result<Content, SaveError> {
        let mut hash = Sha256::new();
        if self == Self::State {
            let mut input = BufReader::new(input);
            let mut read_any = false;
            loop {
                let bytes = match input.fill_buf() {
                    Ok([]) => break,
                    Ok(bytes) => bytes,
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(error) => return Err(SaveError::io(path, error)),
                };
                read_any = true;
                hash.update(bytes);
                let len = bytes.len();
                input.consume(len);
            }
            if !read_any {
                return Err(SaveError::Reference(path.display().to_string()));
            }
            return Ok(Content::Named {
                digest: hash.finalize().into(),
                wav: None,
            });
        }

        let (audio, channels) = Audio::read_wav_file(input).map_err(|source| SaveError::Media {
            path: path.to_owned(),
            source,
        })?;
        if audio.frames.is_empty() {
            return Err(SaveError::Reference(path.display().to_string()));
        }
        if self == Self::Sample {
            return Content::sample(path, audio, channels);
        }
        if channels != 1 {
            if let Self::Wavetable(TableScope::AuroraTable(frames @ 1..=256)) = self
                && channels == 2
                && audio.frames.len() == frames as usize * 2048
            {
                return Ok(Content::LegacyStereoTable);
            }
            return Err(SaveError::Reference(path.display().to_string()));
        }
        // Wavetable names use only mono PCM, without the sample metadata header.
        let mut bytes = [0_u8; 8192];
        for frames in audio.frames.chunks(bytes.len() / 4) {
            for (frame, destination) in frames.iter().zip(bytes.chunks_exact_mut(4)) {
                destination.copy_from_slice(&frame[0].to_le_bytes());
            }
            hash.update(&bytes[..frames.len() * 4]);
        }
        Ok(Content::Named {
            digest: hash.finalize().into(),
            wav: None,
        })
    }
}

enum SampleData {
    Decoded(Audio, u16),
    Staged(tempfile::NamedTempFile),
}

enum Content {
    Named {
        digest: [u8; 32],
        wav: Option<SampleData>,
    },
    LegacyStereoTable,
}

impl Content {
    fn large_wav(
        path: &Path,
        mut input: &File,
        stage: Option<&Path>,
    ) -> Result<Option<Self>, SaveError> {
        let failure = |error| SaveError::io(path, error);
        if input.metadata().map_err(failure)?.len() <= 8 * 1024 * 1024 {
            return Ok(None);
        }
        let Ok(reader) = WavReader::open(input.try_clone().map_err(failure)?) else {
            input.rewind().map_err(failure)?;
            return Ok(None);
        };
        let mut copy = stage
            .map(tempfile::NamedTempFile::new_in)
            .transpose()
            .map_err(failure)?;
        let info = PreparedAudioInfo::from_disk(
            &DiskAudio::new(reader),
            copy.as_mut().map(|file| file.as_file_mut()),
        )?;
        Ok(Some(Self::Named {
            digest: info.digest,
            wav: copy.map(SampleData::Staged),
        }))
    }

    fn matches_digest(&self, expected: &[u8; 32]) -> bool {
        matches!(self, Self::Named { digest, .. } if digest == expected)
    }

    fn sample(path: &Path, audio: Audio, channels: u16) -> Result<Self, SaveError> {
        let info = PreparedAudioInfo::from_pcm(&audio, channels)
            .ok_or_else(|| SaveError::Reference(path.display().to_string()))?;
        Ok(Self::Named {
            digest: info.digest,
            wav: Some(SampleData::Decoded(audio, channels)),
        })
    }
}

enum InputFile {
    Bundle(PathBuf),
    Temporary(tempfile::NamedTempFile),
    GrantedSample(PathBuf),
}

impl InputFile {
    fn path(&self) -> &Path {
        match self {
            Self::Bundle(path) | Self::GrantedSample(path) => path,
            Self::Temporary(file) => file.path(),
        }
    }
}

pub(crate) fn prepare(
    document: &ProjectDocument,
    stage: &Stage<'_>,
    manifest: &mut Value,
) -> Result<(), SaveError> {
    let mut assets = Assets {
        document,
        stage,
        references: HashMap::new(),
    };
    assets.walk(manifest, &mut String::new(), TableScope::Other)
}

pub(crate) fn apply_script_removals(
    document: &ProjectDocument,
    stage: &Stage<'_>,
    original: &mut Value,
    edited: &Value,
) -> Result<(), SaveError> {
    for id in document.removed_script_items() {
        if edited["scripting"]["items"]
            .as_array()
            .is_some_and(|items| items.iter().any(|item| item["id"].as_str() == Some(id)))
        {
            continue;
        }
        let Some(items) = original
            .get_mut("scripting")
            .and_then(|scripting| scripting.get_mut("items"))
            .and_then(Value::as_array_mut)
        else {
            continue;
        };
        let Some(index) = items
            .iter()
            .position(|item| item["id"].as_str() == Some(id))
        else {
            continue;
        };
        let item = &items[index];
        let extension = if item["kind"] == "toolPatch" {
            "patch.json"
        } else {
            "js"
        };
        let reference = format!("scripting/{id}.{extension}");
        if item["file"].as_str() == Some(&reference) {
            stage.remove_bundle_entry(&stage.path().join(reference))?;
        }
        items.remove(index);
    }
    Ok(())
}

struct Assets<'a, 's> {
    document: &'a ProjectDocument,
    stage: &'a Stage<'s>,
    references: HashMap<(Asset, String), String>,
}

impl Assets<'_, '_> {
    fn walk(
        &mut self,
        value: &mut Value,
        path: &mut String,
        mut scope: TableScope,
    ) -> Result<(), SaveError> {
        if let Some(kind) = asset_kind(path, scope) {
            let Some(reference) = value.as_str() else {
                return if value.is_null()
                    && (kind == Asset::State
                        || path == "/tracks[]/instrument/voiceSamples[]/sample")
                {
                    Ok(())
                } else {
                    Err(SaveError::Reference(path.clone()))
                };
            };
            if reference.is_empty()
                && matches!(
                    path.as_str(),
                    "/tracks[]/instrument/sampler/sample"
                        | "/tracks[]/instrument/voiceSamples[]/sample"
                        | "/tracks[]/instrument/wavetables[]/sample"
                )
            {
                return Ok(());
            }
            let rewritten = self.normalize(kind, reference)?;
            *value = Value::String(rewritten);
            return Ok(());
        }

        match value {
            Value::Object(fields) => {
                match path.as_str() {
                    "/tracks[]/instrument"
                        if fields.get("kind").and_then(Value::as_i64) == Some(5)
                            && fields.get("pluginId").is_none_or(Value::is_null) =>
                    {
                        scope = TableScope::Aurora;
                    }
                    "/tracks[]/instrument/wavetables[]" if scope == TableScope::Aurora => {
                        scope = TableScope::AuroraTable(
                            fields.get("frames").and_then(Value::as_u64).unwrap_or(0),
                        );
                    }
                    "/tracks[]/audioClips[]"
                    | "/tracks[]/takes[]"
                    | "/tracks[]/sessionSlots[]/audio"
                    | "/tracks[]/instrument/mosaicSamples[]"
                    | "/tracks[]/instrument/rackGrainSamples[]"
                        if !fields.contains_key("sample") =>
                    {
                        return Err(SaveError::Reference(path.clone()));
                    }
                    "/scripting/items[]" | "/scripting/devices[]" | "/scripting/samples[]" => {
                        self.validate_script(path, fields)?;
                    }
                    _ => {}
                }
                for (key, child) in fields {
                    let length = path.len();
                    path.push('/');
                    for c in key.chars() {
                        match c {
                            '~' => path.push_str("~0"),
                            '/' => path.push_str("~1"),
                            '[' => path.push_str("~2"),
                            ']' => path.push_str("~3"),
                            _ => path.push(c),
                        }
                    }
                    self.walk(child, path, scope)?;
                    path.truncate(length);
                }
            }
            Value::Array(values) => {
                let length = path.len();
                path.push_str("[]");
                for child in values {
                    self.walk(child, path, scope)?;
                }
                path.truncate(length);
            }
            Value::String(value) => {
                if self.document.staged_plugin_state(value)?.is_some() {
                    self.normalize(Asset::State, value)?;
                }
                self.validate_opaque_path(path, value)?;
            }

            _ => {}
        }
        Ok(())
    }

    fn normalize(&mut self, kind: Asset, reference: &str) -> Result<String, SaveError> {
        let key = (kind, reference.to_owned());
        if let Some(name) = self.references.get(&key) {
            return Ok(name.clone());
        }
        let normalized = reference.replace('\\', "/");
        let is_sample = kind != Asset::State;
        let staged = if kind == Asset::State {
            self.document.staged_plugin_state(reference)?
        } else {
            None
        };
        let input = if let Some(path) = staged {
            InputFile::Temporary(self.stage.copy_external(path)?)
        } else if is_sample && Path::new(&normalized).is_absolute() {
            self.import_sample(kind, reference)?
        } else {
            let local = self.stage.path().join(relative_asset_path(reference)?);
            match fs::symlink_metadata(&local) {
                Ok(info) if info.is_file() => InputFile::Bundle(local),
                Ok(_) => return Err(SaveError::UnsafePath(local)),
                Err(error) if is_sample && error.kind() == io::ErrorKind::NotFound => {
                    self.import_sample(kind, reference)?
                }
                Err(error) => return Err(SaveError::io(&local, error)),
            }
        };
        let from = input.path();
        let content = if matches!(input, InputFile::GrantedSample(_)) {
            self.stage.read_external(from, |file| {
                if let Some(sample) = Content::large_wav(from, file, Some(self.stage.path()))? {
                    return Ok(sample);
                }
                let input = file
                    .try_clone()
                    .map_err(|error| SaveError::io(from, error))?;
                let (audio, channels) =
                    ndms_import::decode_file(input).map_err(|source| SaveError::AudioImport {
                        path: from.to_owned(),
                        source,
                    })?;
                Content::sample(from, audio, channels)
            })?
        } else {
            let copy = (!original_sample_name(&normalized)).then_some(self.stage.path());
            kind.read(from, copy)?
        };
        let Content::Named { digest, wav } = content else {
            // The bundle snapshot already contains the original stereo file. Never publish
            // it as a newly imported mono table or reuse it for a content-name collision.
            if !matches!(input, InputFile::Bundle(_)) {
                return Err(SaveError::Reference(reference.into()));
            }
            relative_asset_path(&normalized)?;
            self.references.insert(key, normalized.clone());
            return Ok(normalized);
        };
        if kind == Asset::Sample
            && let Some(asset) = self.document.prepared_audio(Path::new(reference))
            && digest != asset.info().digest
        {
            return Err(SaveError::InputChanged(asset.path().to_owned()));
        }
        let name = if kind == Asset::Sample
            && matches!(input, InputFile::Bundle(_))
            && original_sample_name(&normalized)
        {
            // Nota seeds sample names from v39 bundles so an existing content name stays stable.
            normalized
        } else {
            kind.content_name(&digest)
        };
        if let Some(path) = staged
            && name != reference
        {
            return Err(SaveError::InputChanged(path.to_owned()));
        }
        let target = self.stage.path().join(&name);
        if target != from {
            match fs::symlink_metadata(&target) {
                Ok(info) if info.is_file() && kind.read(&target, None)?.matches_digest(&digest) => {
                }
                Ok(_) => return Err(SaveError::AssetCollision(target)),
                Err(error) if error.kind() == io::ErrorKind::NotFound => match wav {
                    Some(SampleData::Decoded(audio, channels)) => {
                        self.stage.write_sample(&target, &audio, channels)?
                    }
                    Some(SampleData::Staged(file)) => {
                        self.stage.place_staged_sample(file, &target)?
                    }
                    None => self.stage.copy_asset(from, &target)?,
                },
                Err(error) => return Err(SaveError::io(&target, error)),
            }
        }
        self.references.insert(key, name.clone());
        Ok(name)
    }

    fn import_sample(&self, kind: Asset, reference: &str) -> Result<InputFile, SaveError> {
        let source = self.document.resolve_sample(reference)?;
        let root = self.document.root();
        if !root.as_os_str().is_empty()
            && let Ok(relative) = source.strip_prefix(root)
        {
            let local = self.stage.path().join(relative);
            if !local.is_file() {
                return Err(SaveError::InputChanged(source));
            }

            if kind == Asset::Sample && Path::new(reference).is_absolute() {
                return Ok(InputFile::GrantedSample(local));
            }
            return Ok(InputFile::Bundle(local));
        }
        if kind == Asset::Sample {
            return Ok(InputFile::GrantedSample(source));
        }
        Ok(InputFile::Temporary(self.stage.copy_external(&source)?))
    }

    fn validate_script(
        &self,
        path: &str,
        fields: &serde_json::Map<String, Value>,
    ) -> Result<(), SaveError> {
        let invalid = || SaveError::Reference(path.to_owned());
        let file = fields
            .get("file")
            .and_then(Value::as_str)
            .ok_or_else(invalid)?;
        let expected = if path == "/scripting/items[]" {
            let id = fields
                .get("id")
                .and_then(Value::as_str)
                .and_then(|id| Uuid::parse_str(id).ok())
                .ok_or_else(invalid)?;
            let ext = if fields.get("kind").and_then(Value::as_str) == Some("toolPatch") {
                "patch.json"
            } else {
                "js"
            };
            format!("scripting/{id}.{ext}")
        } else {
            let fingerprint = fields
                .get("fingerprint")
                .and_then(Value::as_str)
                .filter(|part| part.len() == 64 && part.bytes().all(|c| c.is_ascii_hexdigit()))
                .ok_or_else(invalid)?;
            if path == "/scripting/samples[]" {
                format!("custom/samples/{fingerprint}.wav")
            } else {
                format!("custom/{fingerprint}.js")
            }
        };
        if file != expected {
            return Err(invalid());
        }
        let destination = self.stage.path().join(&expected);
        if self.document.staged_script_sidecar(&expected).is_some() {
            let source = self.document.resolve_bundle_file(&expected)?;
            self.stage.replace_script_asset(&source, &destination)?;
        }
        if !destination.is_file() {
            return Err(invalid());
        }
        Ok(())
    }

    fn validate_opaque_path(&self, path: &str, value: &str) -> Result<(), SaveError> {
        if matches!(
            path,
            "/tracks[]/audioClips[]/source"
                | "/tracks[]/takes[]/source"
                | "/tracks[]/sessionSlots[]/audio/source"
                | "/tracks[]/instrument/voiceSamples[]/source"
                | "/scripting/items[]/draft/source"
        ) {
            return Ok(());
        }
        let key = path
            .rsplit('/')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        if value.is_empty()
            || matches!(
                key.as_str(),
                "name" | "description" | "author" | "request" | "pluginid"
            )
        {
            return Ok(());
        }
        let normalized = value.replace('\\', "/");
        if normalized
            .get(..5)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("file:"))
            || normalized.split('/').any(|part| part == "..")
        {
            return Err(SaveError::Metadata(path.to_owned()));
        }
        let absolute_path =
            normalized.starts_with('/') || normalized.as_bytes().get(1) == Some(&b':');
        if absolute_path
            && Path::new(&normalized).extension().is_some_and(|extension| {
                ["wav", "bin", "json", "js"]
                    .iter()
                    .any(|known| extension.eq_ignore_ascii_case(known))
            })
        {
            return Err(SaveError::Metadata(path.to_owned()));
        }
        let explicit_path = absolute_path || normalized.starts_with("./");
        let file_key = ["file", "path", "asset", "sample", "state", "attachment"]
            .iter()
            .any(|suffix| key.trim_end_matches("[]").ends_with(suffix));
        let bundle_path = ["samples/", "plugin-states/", "scripting/", "custom/"]
            .iter()
            .any(|prefix| normalized.starts_with(prefix));
        if bundle_path
            || (file_key && (explicit_path || normalized.contains('/') || normalized.contains('.')))
        {
            let relative = relative_asset_path(&normalized)
                .map_err(|_| SaveError::Metadata(path.to_owned()))?;
            if !self.stage.path().join(relative).is_file() {
                return Err(SaveError::Metadata(path.to_owned()));
            }
        }
        Ok(())
    }
}

fn original_sample_name(relative: &str) -> bool {
    relative
        .strip_prefix("samples/")
        .and_then(|file| file.strip_suffix(".wav"))
        .is_some_and(|name| {
            name.len() == 32
                && name
                    .bytes()
                    .all(|c| c.is_ascii_digit() || matches!(c, b'a'..=b'f'))
        })
}

fn asset_kind(path: &str, scope: TableScope) -> Option<Asset> {
    match path {
        "/tracks[]/audioClips[]/sample"
        | "/tracks[]/takes[]/sample"
        | "/tracks[]/sessionSlots[]/audio/sample"
        | "/tracks[]/instrument/sampler/sample"
        | "/tracks[]/instrument/voiceSamples[]/sample"
        | "/tracks[]/instrument/mosaicSamples[]/sample"
        | "/tracks[]/instrument/rackGrainSamples[]/sample" => Some(Asset::Sample),
        "/tracks[]/instrument/wavetables[]/sample" => Some(Asset::Wavetable(scope)),
        "/tracks[]/instrument/state"
        | "/tracks[]/instrument/preview"
        | "/tracks[]/frozenState"
        | "/tracks[]/midiEffects[]/state"
        | "/tracks[]/devices[]/state"
        | "/tracks[]/devices[]/preview"
        | "/master/devices[]/state"
        | "/master/devices[]/preview" => Some(Asset::State),
        _ => None,
    }
}
