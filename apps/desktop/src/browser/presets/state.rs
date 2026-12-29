// SPDX-License-Identifier: AGPL-3.0-only

//! Device state inside the settings record. Standalone files use `document`.

use ndms_session::preset::{CustomPreset, MosaicPreset};

use super::*;

const SIZE_ERROR: &str = "Preset data exceeds its size limit";

fn decode_effect_state<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Arc<[u8]>, D::Error> {
    decode_bytes::<D, { preset::MAX_EFFECT_STATE_BYTES }>(deserializer)
}

/// The band text of an EQ or the state of a Fusion.
#[derive(Clone, Deserialize, Serialize)]
pub(super) struct PortableState(
    #[serde(
        serialize_with = "encode_bytes",
        deserialize_with = "decode_effect_state"
    )]
    pub(super) Arc<[u8]>,
);

impl PortableState {
    pub(super) fn new(state: Arc<[u8]>) -> Option<Self> {
        (!state.is_empty()).then_some(Self(state))
    }
}

struct Budget(usize);

impl Budget {
    fn spend<E: de::Error>(&mut self, bytes: usize) -> Result<(), E> {
        self.0 = self
            .0
            .checked_sub(bytes)
            .ok_or_else(|| E::custom(SIZE_ERROR))?;
        Ok(())
    }

    fn decode<E: de::Error>(&mut self, text: &str) -> Result<Vec<u8>, E> {
        if text.len() > self.0.div_ceil(3) * 4 {
            return Err(E::custom(SIZE_ERROR));
        }
        let bytes = STANDARD.decode(text).map_err(E::custom)?;
        self.spend(bytes.len())?;
        Ok(bytes)
    }
}

#[derive(Clone)]
pub(super) struct PortableMosaic(pub(super) Arc<MosaicPreset>);

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct MosaicFile {
    program: String,
    samples: Vec<String>,
}

impl Serialize for PortableMosaic {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        MosaicFile {
            program: self.0.program.clone(),
            samples: self
                .0
                .samples
                .iter()
                .map(|wav| STANDARD.encode(wav))
                .collect(),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for PortableMosaic {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let file = MosaicFile::deserialize(deserializer)?;
        let mut budget = Budget(ndms_project::MAX_STATE_BYTES);
        budget.spend(file.program.len())?;
        let samples = file.samples.iter().map(|wav| budget.decode(wav));
        Ok(Self(Arc::new(MosaicPreset {
            samples: samples.collect::<Result<_, _>>()?,
            program: file.program,
        })))
    }
}

#[derive(Clone)]
pub(super) struct PortableCustom(pub(super) Arc<CustomPreset>);

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct CustomFile {
    state: String,
    #[serde(deserialize_with = "deserialize_custom_sources")]
    scripts: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    samples: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    controls: BTreeMap<String, f32>,
}

impl Serialize for PortableCustom {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let samples = self.0.samples.iter();
        CustomFile {
            state: STANDARD.encode(&self.0.state),
            scripts: self.0.scripts.clone(),
            samples: samples
                .map(|(name, wav)| (name.clone(), STANDARD.encode(wav)))
                .collect(),
            controls: self.0.controls.clone(),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for PortableCustom {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let file = CustomFile::deserialize(deserializer)?;
        let mut budget = Budget(ndms_project::MAX_STATE_BYTES);
        let state = budget.decode(&file.state)?;
        let mut samples = BTreeMap::new();
        for (name, wav) in file.samples {
            samples.insert(name, budget.decode(&wav)?);
        }
        Ok(Self(Arc::new(CustomPreset {
            state,
            scripts: file.scripts,
            samples,
            controls: file.controls,
        })))
    }
}
