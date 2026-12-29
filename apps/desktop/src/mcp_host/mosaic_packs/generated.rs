// SPDX-License-Identifier: AGPL-3.0-only

use std::hash::{BuildHasher, RandomState};
use std::io::{self, Write};
use std::path::Path;
use std::sync::Arc;

use ndms_mcp::{
    GeneratedMultisamplePreset, HostRequestError, MosaicPresetDocument, generated_preset_reference,
    valid_mosaic_label,
};

use super::Reviews;
use super::directory::{Directory, StagedDirectory, invalid};

#[derive(Clone)]
pub(crate) struct Destination {
    samples: Arc<Directory>,
    presets: Arc<Directory>,
}

impl Destination {
    pub(crate) fn samples_path(&self) -> &Path {
        self.samples.path()
    }

    pub(crate) fn presets_path(&self) -> &Path {
        self.presets.path()
    }

    pub(in crate::mcp_host) fn still_approved(&self, reviews: &Reviews) -> bool {
        reviews
            .save_destination()
            .is_some_and(|current| self.same(&current))
    }

    pub(crate) fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.samples, &other.samples) && Arc::ptr_eq(&self.presets, &other.presets)
    }
}

#[cfg(test)]
impl Destination {
    pub(crate) fn synthetic(base: &Path) -> Self {
        let base = base.canonicalize().unwrap();
        for name in ["samples", "presets"] {
            std::fs::create_dir(base.join(name)).unwrap();
        }
        Self {
            samples: Arc::new(Directory::open(&base.join("samples")).unwrap()),
            presets: Arc::new(Directory::open(&base.join("presets")).unwrap()),
        }
    }
}

impl Reviews {
    pub(in crate::mcp_host) fn save_destination(&self) -> Option<Destination> {
        if !self.share || self.work.is_some() || self.pending.is_some() {
            return None;
        }
        Some(Destination {
            samples: self.samples.clone()?,
            presets: self.presets.clone()?,
        })
    }

    pub(in crate::mcp_host) fn refresh_generated(&mut self, ctx: &eframe::egui::Context) {
        self.refresh(ctx);
    }
}

pub(crate) struct GeneratedWrite {
    samples: StagedDirectory,
    presets: StagedDirectory,
    receipts: Vec<String>,
}

pub(crate) fn collection_name() -> String {
    let suffix = RandomState::new().hash_one(());
    format!("Multisample {suffix:016x}")
}

impl GeneratedWrite {
    pub(in crate::mcp_host) fn stage(
        destination: Destination,
        generated: &[GeneratedMultisamplePreset],
        cancelled: impl Fn() -> bool,
    ) -> io::Result<Self> {
        Self::stage_named(destination, generated, &collection_name(), cancelled)
    }

    pub(crate) fn stage_named(
        destination: Destination,
        generated: &[GeneratedMultisamplePreset],
        collection: &str,
        cancelled: impl Fn() -> bool,
    ) -> io::Result<Self> {
        if generated.is_empty() || cancelled() {
            return Err(invalid());
        }
        let (entries, mut preset_bytes_left) = super::library::index(&destination.presets)?;
        if entries.len() + generated.len() > super::library::MAX_PRESETS {
            return Err(invalid());
        }
        let audio_folder = format!("{collection} Audio");
        let mut samples = StagedDirectory::create(destination.samples, audio_folder.clone())?;
        let mut presets = StagedDirectory::create(destination.presets, collection.to_owned())?;
        let mut receipts = Vec::new();
        let mut bytes_left = 256_u64 * 1024 * 1024;
        let mut frames_left = 32_usize * 1024 * 1024;
        for (index, preset) in generated.iter().enumerate() {
            let mut paths = Vec::with_capacity(preset.samples.len());
            for (sample_index, sample) in preset.samples.iter().enumerate() {
                if cancelled()
                    || !(8_000..=192_000).contains(&sample.audio.sample_rate)
                    || !(1..=2).contains(&sample.channels)
                {
                    return Err(invalid());
                }
                let frames = sample.audio.frames.len();
                frames_left = frames_left.checked_sub(frames).ok_or_else(invalid)?;
                bytes_left = bytes_left
                    .checked_sub(128 + frames as u64 * u64::from(sample.channels) * 4)
                    .ok_or_else(invalid)?;
                let file = format!("{:02}-{:02}.wav", index + 1, sample_index + 1);
                paths.push(format!("{audio_folder}/{file}"));
                samples.write_new(file, |output| {
                    sample
                        .audio
                        .write_wav_to(output, sample.channels)
                        .map_err(|_| invalid())
                })?;
            }
            let name = if valid_mosaic_label(&preset.name) {
                preset.name.clone()
            } else {
                format!("Instrument {}", index + 1)
            };
            let document = MosaicPresetDocument::from_program(&name, &preset.program, &paths, &[])
                .map_err(|_| invalid())?;
            let reference = generated_preset_reference(collection, index, &preset.name);
            let (_, file) = reference.split_once('/').ok_or_else(invalid)?;
            let bytes = serde_json::to_vec_pretty(&document).map_err(|_| invalid())?;
            preset_bytes_left = preset_bytes_left
                .checked_sub(bytes.len() as u64)
                .ok_or_else(invalid)?;
            presets.write_new(file.to_owned(), |out| out.write_all(&bytes))?;
            receipts.push(reference);
        }
        Ok(Self {
            samples,
            presets,
            receipts,
        })
    }

    pub(crate) fn publish(mut self) -> Result<(Vec<String>, impl FnOnce()), HostRequestError> {
        self.samples
            .publish()
            .map_err(|_| HostRequestError::Failed)?;
        self.presets
            .publish()
            .map_err(|_| HostRequestError::Failed)?;
        Ok((self.receipts, move || {
            self.samples.keep();
            self.presets.keep();
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ndms_mcp::MultisampleSource;
    use ndms_media::Audio;

    fn fixture() -> (
        tempfile::TempDir,
        Destination,
        Vec<GeneratedMultisamplePreset>,
    ) {
        let root = tempfile::tempdir().unwrap();
        let destination = Destination::synthetic(root.path());
        let audio = Arc::new(Audio {
            sample_rate: 48_000,
            frames: vec![[0.25; 2]; 32],
        });
        let preset = GeneratedMultisamplePreset {
            name: "keys".into(),
            program: "mosaic 1\nfile bundleSample:0\ngroup\nzone f=0 root=60\n".into(),
            samples: vec![MultisampleSource {
                reference: "opaque-approved-reference".into(),
                name: "keys_C4.wav".into(),
                audio,
                channels: 1,
            }],
        };
        (root, destination, vec![preset])
    }

    #[test]
    fn mosaic_generated_presets_publish_and_reload_through_the_pack_reader() {
        let (_temp, destination, presets) = fixture();
        let staged =
            GeneratedWrite::stage_named(destination.clone(), &presets, "Collection", || false)
                .unwrap();
        assert!(
            super::super::library::list(&destination.presets)
                .unwrap()
                .is_empty()
        );
        let (saved, complete) = staged.publish().unwrap();
        assert_eq!(saved, ["Collection/01-keys.notapreset"]);
        complete();
        let entries = super::super::library::list(&destination.presets).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].row.name, "keys");
        let plan = entries[0].preset.plan().unwrap();
        assert_eq!(plan.sample_paths, ["Collection Audio/01-01.wav"]);
        let assets =
            super::super::library::prepare_audio(Some(&destination.samples), &plan, || false)
                .unwrap();
        assert_eq!(
            ndms_media::Audio::read(assets[0].as_ref().unwrap().path())
                .unwrap()
                .frames,
            presets[0].samples[0].audio.frames
        );
    }

    #[test]
    fn mosaic_generated_presets_reindex_prefixed_long_names_without_changing_the_title() {
        for len in [117, 118, 120] {
            let (_temp, destination, mut presets) = fixture();
            let name = format!("{}音", "a".repeat(len - 3));
            presets[0].name = name.clone();
            let staged =
                GeneratedWrite::stage_named(destination.clone(), &presets, "Shelf", || false)
                    .unwrap();
            let (receipts, complete) = staged.publish().unwrap();
            complete();
            assert_eq!(receipts, [generated_preset_reference("Shelf", 0, &name)]);
            let entries = super::super::library::list(&destination.presets).unwrap();
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0].row.name, name);
            let plan = entries[0].preset.plan().unwrap();
            let files =
                super::super::library::prepare_audio(Some(&destination.samples), &plan, || false)
                    .unwrap();
            assert_eq!(
                ndms_media::Audio::read(files[0].as_ref().unwrap().path())
                    .unwrap()
                    .frames,
                presets[0].samples[0].audio.frames
            );
        }
    }

    #[test]
    fn mosaic_generated_presets_recheck_staged_files_before_confirming() {
        for change in ["missing", "replaced", "shorter", "extra"] {
            let (_temp, destination, presets) = fixture();
            let staged =
                GeneratedWrite::stage_named(destination.clone(), &presets, "Check", || false)
                    .unwrap();
            let wav = destination
                .samples
                .path()
                .join(".ndms-mosaic-Check Audio/01-01.wav");
            match change {
                "missing" => std::fs::remove_file(&wav).unwrap(),
                "replaced" => {
                    let replacement = destination.samples.path().join("replacement.wav");
                    std::fs::copy(&wav, &replacement).unwrap();
                    std::fs::rename(replacement, &wav).unwrap();
                }
                "shorter" => std::fs::write(&wav, b"modified").unwrap(),
                _ => std::fs::write(wav.with_file_name("other.wav"), b"extra").unwrap(),
            };
            assert!(staged.publish().is_err(), "{change}");
            assert!(destination.presets.child("Check").is_err());
            assert!(destination.samples.child("Check Audio").is_err());
            if change == "replaced" {
                assert!(wav.is_file());
            }
        }
    }

    #[test]
    fn mosaic_generated_presets_never_overwrite_and_roll_back_unaccepted_writes() {
        let (_temp, destination, presets) = fixture();
        let staged =
            GeneratedWrite::stage_named(destination.clone(), &presets, "Existing", || false)
                .unwrap();
        let occupied = destination.presets.ensure_child("Existing").unwrap();
        assert!(occupied.put_new("keep.txt", b"owner data").unwrap());
        assert!(staged.publish().is_err());
        assert!(destination.samples.child("Existing Audio").is_err());
        let keep = occupied.file("keep.txt", 64).unwrap();
        assert_eq!(
            super::super::directory::text(keep, 64).unwrap(),
            "owner data"
        );

        let staged =
            GeneratedWrite::stage_named(destination.clone(), &presets, "Rolled Back", || false)
                .unwrap();
        let (_, complete) = staged.publish().unwrap();
        drop(complete);
        assert!(destination.presets.child("Rolled Back").is_err());
        assert!(destination.samples.child("Rolled Back Audio").is_err());
    }
}
