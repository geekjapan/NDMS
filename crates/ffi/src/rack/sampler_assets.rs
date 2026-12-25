// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    collections::HashMap,
    hash::{DefaultHasher, Hash, Hasher},
    path::PathBuf,
    sync::Arc,
};

use ndms_media::Audio;
use ndms_racks::EmbeddedSample;

use crate::{
    NotaResult,
    state::{SampleAsset, SampleStorage, allocate_sample_id},
};

#[derive(Default)]
pub(crate) struct Assets {
    by_id: HashMap<i64, SampleAsset>,
    by_fingerprint: HashMap<u64, Vec<i64>>,
}

impl Assets {
    pub(crate) fn sample(&self, id: i64) -> Option<&SampleAsset> {
        self.by_id.get(&id)
    }

    pub(crate) fn resolve(&mut self, sample: &EmbeddedSample) -> Result<i64, NotaResult> {
        if sample.samples.is_empty() {
            return Ok(0);
        }
        let width = u16::try_from(sample.channels).map_err(|_| NotaResult::InvalidArg)?;
        let channels = usize::from(width);
        if !matches!(channels, 1 | 2) || !sample.samples.len().is_multiple_of(channels) {
            return Err(NotaResult::InvalidArg);
        }
        let rate = sample.sample_rate.round() as u32;
        let mut hash = DefaultHasher::new();
        rate.hash(&mut hash);
        sample.channels.hash(&mut hash);
        for value in &sample.samples {
            value.to_bits().hash(&mut hash);
        }
        let fingerprint = hash.finish();
        let pcm = || {
            sample
                .samples
                .chunks_exact(channels)
                .map(|frame| [frame[0], *frame.get(1).unwrap_or(&frame[0])])
        };
        if let Some(ids) = self.by_fingerprint.get(&fingerprint) {
            for &id in ids {
                let asset = &self.by_id[&id];
                let SampleStorage::Memory(audio) = &asset.storage else {
                    continue;
                };
                if asset.channels == width
                    && audio.sample_rate == rate
                    && audio.frames.iter().copied().eq(pcm())
                {
                    return Ok(id);
                }
            }
        }
        let id = allocate_sample_id()?;
        let audio = Audio {
            sample_rate: rate,
            frames: pcm().collect(),
        };
        self.by_id.insert(
            id,
            SampleAsset {
                id,
                path: PathBuf::new(),
                storage: SampleStorage::Memory(Arc::new(audio)),
                channels: width,
            },
        );
        self.by_fingerprint.entry(fingerprint).or_default().push(id);
        Ok(id)
    }
}
