// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.
// The NRK1 layout follows RackState.cpp at Nota ea4778c2d0b1048340542d955fdaec28642636e7.

use crate::{MAX_BLOB_BYTES, MAX_RACK_BYTES, RackError};

const MAGIC: &[u8; 4] = b"NRK1";
const CURRENT_VERSION: u32 = 11;
const MAX_DEPTH: usize = 1;
const MAX_CHAINS: usize = 128;
const MAX_MIDI_CHAINS: usize = 16;
pub(crate) const MAX_DEVICES: usize = 1024;
const MAX_MAPPINGS: usize = 8192;
pub(crate) const MAX_PARAMS: usize = 16_384;
const MAX_STRING_BYTES: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RackKind {
    Instrument,
    Drum,
    Audio,
    Midi,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RackState {
    pub kind: RackKind,
    pub version: u32,
    pub macro_values: [f32; 8],
    pub macro_names: [String; 8],
    pub volume: f32,
    pub glide: f32,
    pub swing: f32,
    pub humanize: f32,
    pub mode: i32,
    pub dry_wet: f32,
    pub pdc: bool,
    pub selector: f32,
    pub selector_follow: bool,
    pub mono: bool,
    pub merge: bool,
    pub thru: bool,
    pub mappings: Vec<MacroMapping>,
    pub chains: Vec<Chain>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MacroMapping {
    pub macro_index: i32,
    pub chain: i32,
    pub device: i32,
    pub parameter: i32,
    pub min: f32,
    pub max: f32,
    pub curve: i32,
}

impl MacroMapping {
    pub fn value(&self, normalized: f32) -> f32 {
        let normalized = normalized.clamp(0.0, 1.0);
        let shaped = match self.curve {
            1 => normalized * normalized,
            2 => normalized.sqrt(),
            3 => normalized * normalized * (3.0 - 2.0 * normalized),
            _ => normalized,
        };
        self.min + shaped * (self.max - self.min)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Chain {
    pub gain: f32,
    pub pan: f32,
    pub mute: bool,
    pub solo: bool,
    pub trigger: i32,
    pub key: [i32; 2],
    pub velocity: [i32; 2],
    pub choke_group: i32,
    pub tune: i32,
    pub decay: f32,
    pub name: String,
    pub instrument: Child,
    pub sampler: Option<EmbeddedSample>,
    pub effects: Vec<Child>,
    pub select: [i32; 2],
    pub transpose: i32,
    pub velocity_scale: f32,
    pub midi: Vec<Child>,
}

impl Chain {
    /// Public rack queries use -2 for an empty slot and -1 for a plug-in.
    pub fn instrument_kind(&self) -> i32 {
        if self.instrument.kind == -1 && self.instrument.plugin_id.is_empty() {
            -2
        } else {
            self.instrument.kind
        }
    }
}

impl Default for Chain {
    fn default() -> Self {
        Self {
            gain: 1.0,
            pan: 0.0,
            mute: false,
            solo: false,
            trigger: -1,
            key: [0, 127],
            velocity: [0, 127],
            choke_group: 0,
            tune: 0,
            decay: 1.0,
            name: String::new(),
            instrument: Child::default(),
            sampler: None,
            effects: Vec::new(),
            select: [0, 127],
            transpose: 0,
            velocity_scale: 1.0,
            midi: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Child {
    pub kind: i32,
    pub plugin_id: String,
    pub bypassed: bool,
    pub params: Vec<f32>,
    pub payload: Payload,
    pub preview: Vec<u8>,
    pub damaged: Option<DamagedState>,
}

/// State that the song holds although parts of it cannot be read.
#[derive(Clone, Debug, PartialEq)]
pub struct DamagedState {
    stored: Vec<u8>,
    readable: Vec<u8>,
}

impl Child {
    pub fn is_hosted_effect(&self) -> bool {
        self.kind == -1 && !self.plugin_id.is_empty() && self.payload.bytes().is_some()
    }

    /// The bytes that the song keeps for this child. Damaged state stays as it is until an edit
    /// changes the part that could be read from it.
    pub fn stored_state(&self) -> Option<&[u8]> {
        let bytes = self.payload.bytes()?;
        Some(match &self.damaged {
            Some(damaged) if damaged.readable == bytes => &damaged.stored,
            _ => bytes,
        })
    }

    fn recover(&mut self, readable: Option<Vec<u8>>) {
        if let Some(readable) = readable
            && let Payload::Bytes(bytes) = &mut self.payload
        {
            let stored = std::mem::replace(bytes, readable.clone());
            self.damaged = Some(DamagedState { stored, readable });
        }
    }
}

impl Default for Child {
    fn default() -> Self {
        Self {
            kind: -1,
            plugin_id: String::new(),
            bypassed: false,
            params: Vec::new(),
            payload: Payload::Bytes(Vec::new()),
            preview: Vec::new(),
            damaged: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Payload {
    Bytes(Vec<u8>),
    Rack(Box<RackState>),
}

impl Payload {
    pub fn bytes(&self) -> Option<&[u8]> {
        match self {
            Self::Bytes(bytes) => Some(bytes),
            _ => None,
        }
    }

    pub fn rack(&self) -> Option<&RackState> {
        match self {
            Self::Rack(rack) => Some(rack),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct EmbeddedSample {
    pub root: i32,
    pub loop_enabled: bool,
    pub channels: i32,
    pub frames: i64,
    pub sample_rate: f64,
    pub samples: Vec<f32>,
}

impl EmbeddedSample {
    /// The Sampler authoring helpers distinguish a loaded source by its sample field.
    pub fn editor_settings(&self) -> serde_json::Value {
        serde_json::json!({
            "rootNote": self.root,
            "loop": self.loop_enabled,
            "sample": (!self.samples.is_empty()).then_some("Embedded sample"),
        })
    }
}

/// A rack device that plays only the readable part of its saved state.
#[derive(Clone, Debug, PartialEq)]
pub struct DamagedDevice {
    pub chain: String,
    pub device: DamagedKind,
}

/// Which built-in device a damaged state belongs to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DamagedKind {
    Instrument(i32),
    Effect(u32),
}

impl RackState {
    pub fn empty(kind: RackKind) -> Self {
        Self {
            kind,
            version: CURRENT_VERSION,
            macro_values: [0.0; 8],
            macro_names: std::array::from_fn(|_| String::new()),
            volume: 1.0,
            glide: 0.0,
            swing: 0.0,
            humanize: 0.0,
            mode: 0,
            dry_wet: 1.0,
            pdc: true,
            selector: 0.5,
            selector_follow: false,
            mono: false,
            merge: true,
            thru: true,
            mappings: Vec::new(),
            chains: Vec::new(),
        }
    }

    pub fn decode(kind: RackKind, bytes: &[u8]) -> Result<Self, RackError> {
        decode(kind, bytes, 0)
    }

    /// Decodes a rack that a song holds. A damaged device in it keeps its readable part, so that
    /// the other devices play. `encode` writes the damaged bytes back.
    pub fn decode_saved(kind: RackKind, bytes: &[u8]) -> Result<Self, RackError> {
        let mut rack = Self::decode(kind, bytes)?;
        rack.recover_devices();
        Ok(rack)
    }

    /// Decodes a rack that leaves its song, in a copy or a preset. The damaged bytes stay behind.
    pub fn decode_readable(kind: RackKind, bytes: &[u8]) -> Result<Self, RackError> {
        let mut rack = Self::decode_saved(kind, bytes)?;
        rack.forget_damage();
        Ok(rack)
    }

    /// Keeps only the readable part of each damaged device.
    pub fn forget_damage(&mut self) {
        for chain in &mut self.chains {
            chain.instrument.damaged = None;
            if let Payload::Rack(rack) = &mut chain.instrument.payload {
                rack.forget_damage();
            }
            for effect in &mut chain.effects {
                effect.damaged = None;
            }
        }
    }

    fn recover_devices(&mut self) {
        for chain in &mut self.chains {
            let instrument = &mut chain.instrument;
            if let Payload::Rack(rack) = &mut instrument.payload {
                rack.recover_devices();
            } else if instrument.plugin_id.is_empty()
                && let Some(bytes) = instrument.payload.bytes()
            {
                instrument.recover(ndms_instruments::recover_state(instrument.kind, bytes));
            }
            for effect in &mut chain.effects {
                if effect.plugin_id.is_empty()
                    && let Ok(kind) = u32::try_from(effect.kind)
                    && let Some(bytes) = effect.payload.bytes()
                {
                    effect.recover(ndms_effects::recover_state(kind, bytes));
                }
            }
        }
    }

    /// The devices whose saved state is damaged, each with its chain, such as
    /// `chain 1 "Snare": Aurora`.
    pub fn damaged_devices(&self) -> Vec<DamagedDevice> {
        let mut found = Vec::new();
        for (index, chain) in self.chains.iter().enumerate() {
            let location = if chain.name.trim().is_empty() {
                format!("chain {}", index + 1)
            } else {
                format!("chain {} {:?}", index + 1, chain.name)
            };
            let instrument = &chain.instrument;
            if let Payload::Rack(rack) = &instrument.payload {
                found.extend(rack.damaged_devices().into_iter().map(|mut device| {
                    device.chain = format!("{location}, {}", device.chain);
                    device
                }));
            } else if !instrument.bypassed
                && instrument.plugin_id.is_empty()
                && (instrument.damaged.is_some()
                    || instrument.payload.bytes().is_some_and(|bytes| {
                        ndms_instruments::state_is_damaged(instrument.kind, bytes)
                    }))
            {
                found.push(DamagedDevice {
                    chain: location.clone(),
                    device: DamagedKind::Instrument(instrument.kind),
                });
            }
            for effect in chain.effects.iter().filter(|effect| !effect.bypassed) {
                if effect.damaged.is_some()
                    && let Ok(kind) = u32::try_from(effect.kind)
                {
                    found.push(DamagedDevice {
                        chain: location.clone(),
                        device: DamagedKind::Effect(kind),
                    });
                }
            }
        }
        found
    }

    /// Bytes of recorded Strata loops, which have their own size limit.
    pub fn strata_bytes(&self) -> usize {
        self.chains
            .iter()
            .map(|chain| {
                let nested = match &chain.instrument.payload {
                    Payload::Rack(rack) => rack.strata_bytes(),
                    Payload::Bytes(_) => 0,
                };
                let loops = chain.effects.iter().filter(|effect| effect.kind == 15);
                nested
                    + loops
                        .filter_map(|effect| effect.payload.bytes())
                        .map(<[u8]>::len)
                        .sum::<usize>()
            })
            .sum()
    }

    /// Emits the canonical rack layout, upgrading legacy prefixes and owned children.
    pub fn encode(&self) -> Result<Vec<u8>, RackError> {
        let bytes = encode(self, 0)?;
        Self::decode(self.kind, &bytes)?;
        Ok(bytes)
    }
}

fn decode(kind: RackKind, bytes: &[u8], depth: usize) -> Result<RackState, RackError> {
    if depth > MAX_DEPTH {
        return Err(RackError::Invalid("rack nesting exceeds one level"));
    }
    if bytes.len() > MAX_RACK_BYTES {
        return Err(RackError::Invalid("rack state size"));
    }
    let mut input = Reader(bytes);
    if input.take(4)? != MAGIC {
        return Err(RackError::Invalid("rack state magic"));
    }
    let version = input.u32()?;
    if !(1..=CURRENT_VERSION).contains(&version) {
        return Err(RackError::Unsupported("rack state version"));
    }
    let mut rack = RackState::empty(kind);
    rack.version = version;
    for value in &mut rack.macro_values {
        *value = input.f32()?.clamp(0.0, 1.0);
    }
    if version >= 5 {
        rack.volume = input.f32()?;
        rack.glide = input.f32()?;
        for name in &mut rack.macro_names {
            *name = input.string()?;
        }
    }
    if version >= 6 {
        rack.swing = input.f32()?;
        rack.humanize = input.f32()?;
    }
    if version >= 7 {
        rack.mode = input.i32()?;
        rack.dry_wet = input.f32()?;
        rack.pdc = input.flag()?;
        rack.selector = input.f32()?;
        rack.selector_follow = input.flag()?;
    }
    if version >= 9 {
        rack.mono = input.flag()?;
        rack.merge = input.flag()?;
        rack.thru = input.flag()?;
    }
    let mapping_count = input.count(MAX_MAPPINGS, if version >= 5 { 28 } else { 24 })?;
    rack.mappings.reserve(mapping_count);
    for _ in 0..mapping_count {
        rack.mappings.push(MacroMapping {
            macro_index: input.i32()?,
            chain: input.i32()?,
            device: input.i32()?,
            parameter: input.i32()?,
            min: input.f32()?,
            max: input.f32()?,
            curve: if version >= 5 { input.i32()? } else { 0 },
        });
    }
    let chain_limit = if kind == RackKind::Midi {
        MAX_MIDI_CHAINS
    } else {
        MAX_CHAINS
    };
    let chain_count = input.count(chain_limit, 22)?;
    rack.chains.reserve(chain_count);
    for _ in 0..chain_count {
        rack.chains
            .push(decode_chain(&mut input, kind, version, depth)?);
    }
    if !input.0.is_empty() {
        return Err(RackError::Invalid("trailing rack bytes"));
    }
    if bytes.len() - rack.strata_bytes() > MAX_BLOB_BYTES {
        return Err(RackError::Invalid("rack state size"));
    }
    Ok(rack)
}

fn decode_chain(
    input: &mut Reader<'_>,
    parent: RackKind,
    version: u32,
    depth: usize,
) -> Result<Chain, RackError> {
    let mut chain = Chain {
        gain: input.f32()?,
        pan: input.f32()?,
        mute: input.flag()?,
        solo: input.flag()?,
        ..Chain::default()
    };
    if version >= 2 {
        chain.trigger = input.i32()?;
    }
    if version >= 5 {
        chain.key = [input.i32()?, input.i32()?];
        chain.velocity = [input.i32()?, input.i32()?];
    }
    if version >= 6 {
        chain.choke_group = input.i32()?;
        chain.tune = input.i32()?;
        chain.decay = input.f32()?;
    }
    if version >= 8 {
        chain.name = input.string()?;
    }
    let kind = input.i32()?;
    if parent == RackKind::Midi && kind != -1
        || (kind == 4 && parent != RackKind::Instrument)
        || kind < -1
        || matches!(kind, 3 | 19 | 20)
    {
        return Err(RackError::Invalid("instrument placement in rack chain"));
    }
    chain.instrument.kind = kind;
    if kind == -1 && version >= 4 {
        chain.instrument.plugin_id = input.string()?;
        if !matches!(parent, RackKind::Instrument | RackKind::Drum)
            && !chain.instrument.plugin_id.is_empty()
        {
            return Err(RackError::Invalid(
                "hosted instrument placement in rack chain",
            ));
        }
    }
    let blob = input.blob()?;
    chain.instrument.payload = parse_payload(blob, (kind == 4).then_some(RackKind::Drum), depth)?;
    if kind == 1 && version >= 3 {
        chain.sampler = Some(read_sample(input)?);
    }
    let effects = input.count(MAX_DEVICES, 9)?;
    if parent == RackKind::Midi && effects != 0 {
        return Err(RackError::Invalid("audio device in MIDI rack"));
    }
    chain.effects.reserve(effects);
    for _ in 0..effects {
        let kind = input.i32()?;
        let bypassed = input.flag()?;
        let mut child = Child {
            kind,
            bypassed,
            ..Child::default()
        };
        if kind < -1 || kind == 5 {
            return Err(RackError::Invalid("audio effect placement in rack chain"));
        }
        if kind == -1 && version >= 4 {
            child.plugin_id = input.string()?;
            child.payload = Payload::Bytes(input.blob()?.to_vec());
        }
        child.params = input.floats(MAX_PARAMS)?;
        chain.effects.push(child);
    }
    if version >= 9 {
        let low = input.i32()?;
        let high = input.i32()?.clamp(0, 127);
        chain.select = [low.clamp(0, high), high];
        chain.transpose = input.i32()?.clamp(-48, 48);
        chain.velocity_scale = input.f32()?.clamp(0.0, 2.0);
        let midi = input.count(MAX_DEVICES, 13)?;
        if parent == RackKind::Audio && midi != 0 {
            return Err(RackError::Invalid("MIDI device in audio rack"));
        }
        chain.midi.reserve(midi);
        for _ in 0..midi {
            let kind = input.i32()?;
            if !(0..=5).contains(&kind) {
                return Err(RackError::Invalid("MIDI effect placement in rack chain"));
            }
            chain.midi.push(Child {
                kind,
                bypassed: input.flag()?,
                params: input.floats(MAX_PARAMS)?,
                payload: Payload::Bytes(input.blob()?.to_vec()),
                ..Child::default()
            });
        }
    }
    if version >= 10 {
        chain.instrument.preview = input.blob()?.to_vec();
        for effect in &mut chain.effects {
            effect.preview = input.blob()?.to_vec();
        }
    }
    if version >= 11 {
        for effect in &mut chain.effects {
            let blob = input.blob()?;
            if effect.kind >= 0 {
                effect.payload =
                    parse_payload(blob, (effect.kind == 5).then_some(RackKind::Audio), depth)?;
            } else if !blob.is_empty() {
                return Err(RackError::Invalid("hosted effect has extra built-in state"));
            }
        }
    } else {
        for effect in &mut chain.effects {
            if effect.kind == 5 {
                effect.payload = parse_payload(&[], Some(RackKind::Audio), depth)?;
            }
        }
    }
    Ok(chain)
}

fn read_sample(input: &mut Reader<'_>) -> Result<EmbeddedSample, RackError> {
    let root = input.i32()?;
    let loop_enabled = input.flag()?;
    let channels = input.i32()?;
    let frames = input.i64()?;
    let sample_rate = input.f64()?;
    let count = input.count(MAX_BLOB_BYTES / 4, 4)?;
    if !(0..=127).contains(&root)
        || !matches!(channels, 0..=2)
        || frames < 0
        || (channels == 0 && frames != 0)
        || sample_rate <= 0.0
        || u64::try_from(frames)
            .ok()
            .and_then(|frames| frames.checked_mul(channels as u64))
            != Some(count as u64)
    {
        return Err(RackError::Invalid("embedded sampler layout"));
    }
    let samples = input.read_floats(count)?;
    Ok(EmbeddedSample {
        root,
        loop_enabled,
        channels,
        frames,
        sample_rate,
        samples,
    })
}

fn parse_payload(bytes: &[u8], kind: Option<RackKind>, depth: usize) -> Result<Payload, RackError> {
    match kind {
        Some(_) if depth >= MAX_DEPTH => Err(RackError::Invalid("rack nesting exceeds one level")),
        Some(kind) if bytes.is_empty() => Ok(Payload::Rack(Box::new(RackState::empty(kind)))),
        Some(kind) => Ok(Payload::Rack(Box::new(decode(kind, bytes, depth + 1)?))),
        None => Ok(Payload::Bytes(bytes.to_vec())),
    }
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, count: usize) -> Result<&'a [u8], RackError> {
        let (prefix, remainder) = self
            .0
            .split_at_checked(count)
            .ok_or(RackError::Invalid("truncated rack state"))?;
        self.0 = remainder;
        Ok(prefix)
    }

    fn flag(&mut self) -> Result<bool, RackError> {
        match self.take(1)?[0] {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(RackError::Invalid("rack boolean")),
        }
    }

    fn u32(&mut self) -> Result<u32, RackError> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }

    fn i32(&mut self) -> Result<i32, RackError> {
        Ok(i32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }

    fn i64(&mut self) -> Result<i64, RackError> {
        Ok(i64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }

    fn f32(&mut self) -> Result<f32, RackError> {
        let value = f32::from_bits(self.u32()?);
        if !value.is_finite() {
            return Err(RackError::Invalid("non-finite rack parameter"));
        }
        Ok(value)
    }

    fn f64(&mut self) -> Result<f64, RackError> {
        let value = f64::from_le_bytes(self.take(8)?.try_into().unwrap());
        if !value.is_finite() {
            return Err(RackError::Invalid("non-finite rack sample rate"));
        }
        Ok(value)
    }

    fn count(&mut self, max: usize, item_bytes: usize) -> Result<usize, RackError> {
        let count = self.u32()? as usize;
        if count > max || count > self.0.len() / item_bytes {
            return Err(RackError::Invalid("rack item count"));
        }
        Ok(count)
    }

    fn blob(&mut self) -> Result<&'a [u8], RackError> {
        let len = self.u32()? as usize;
        self.take(len)
    }

    fn string(&mut self) -> Result<String, RackError> {
        let bytes = self.blob()?;
        if bytes.len() > MAX_STRING_BYTES {
            return Err(RackError::Invalid("rack string size"));
        }
        std::str::from_utf8(bytes)
            .map(str::to_owned)
            .map_err(|_| RackError::Invalid("rack string UTF-8"))
    }

    fn floats(&mut self, max: usize) -> Result<Vec<f32>, RackError> {
        let count = self.count(max, 4)?;
        self.read_floats(count)
    }

    fn read_floats(&mut self, count: usize) -> Result<Vec<f32>, RackError> {
        (0..count).map(|_| self.f32()).collect()
    }
}

fn encode(rack: &RackState, depth: usize) -> Result<Vec<u8>, RackError> {
    if depth > MAX_DEPTH {
        return Err(RackError::Invalid("rack nesting exceeds one level"));
    }
    let mut out = Writer(MAGIC.to_vec());
    out.u32(CURRENT_VERSION);
    for value in rack.macro_values {
        out.f32(value);
    }
    out.f32(rack.volume);
    out.f32(rack.glide);
    for name in &rack.macro_names {
        out.blob(name.as_bytes())?;
    }
    out.f32(rack.swing);
    out.f32(rack.humanize);
    out.i32(rack.mode);
    out.f32(rack.dry_wet);
    out.flag(rack.pdc);
    out.f32(rack.selector);
    out.flag(rack.selector_follow);
    out.flag(rack.mono);
    out.flag(rack.merge);
    out.flag(rack.thru);
    out.count(rack.mappings.len(), MAX_MAPPINGS)?;
    for mapping in &rack.mappings {
        out.i32(mapping.macro_index);
        out.i32(mapping.chain);
        out.i32(mapping.device);
        out.i32(mapping.parameter);
        out.f32(mapping.min);
        out.f32(mapping.max);
        out.i32(mapping.curve);
    }
    let limit = if rack.kind == RackKind::Midi {
        MAX_MIDI_CHAINS
    } else {
        MAX_CHAINS
    };
    out.count(rack.chains.len(), limit)?;
    for chain in &rack.chains {
        encode_chain(&mut out, chain, depth)?;
    }
    Ok(out.0)
}

fn encode_chain(out: &mut Writer, chain: &Chain, depth: usize) -> Result<(), RackError> {
    let instrument = &chain.instrument;
    out.f32(chain.gain);
    out.f32(chain.pan);
    out.flag(chain.mute);
    out.flag(chain.solo);
    out.i32(chain.trigger);
    for bound in chain.key.into_iter().chain(chain.velocity) {
        out.i32(bound);
    }
    out.i32(chain.choke_group);
    out.i32(chain.tune);
    out.f32(chain.decay);
    out.blob(chain.name.as_bytes())?;
    out.i32(instrument.kind);
    if instrument.kind == -1 {
        out.blob(instrument.plugin_id.as_bytes())?;
    }
    out.child(
        instrument,
        (instrument.kind == 4).then_some(RackKind::Drum),
        depth,
    )?;
    if instrument.kind == 1 {
        let empty = EmbeddedSample {
            root: 60,
            loop_enabled: false,
            channels: 0,
            frames: 0,
            sample_rate: 44100.0,
            samples: Vec::new(),
        };
        let sample = chain.sampler.as_ref().unwrap_or(&empty);
        out.i32(sample.root);
        out.flag(sample.loop_enabled);
        out.i32(sample.channels);
        out.i64(sample.frames);
        out.0.extend_from_slice(&sample.sample_rate.to_le_bytes());
        out.floats(&sample.samples, MAX_BLOB_BYTES / 4)?;
    } else if chain.sampler.is_some() {
        return Err(RackError::Invalid("non-sampler has embedded sample"));
    }
    out.count(chain.effects.len(), MAX_DEVICES)?;
    for effect in &chain.effects {
        out.i32(effect.kind);
        out.flag(effect.bypassed);
        if effect.kind == -1 {
            out.blob(effect.plugin_id.as_bytes())?;
            out.payload(&effect.payload, None, depth)?;
        }
        out.floats(&effect.params, MAX_PARAMS)?;
    }
    out.i32(chain.select[0]);
    out.i32(chain.select[1]);
    out.i32(chain.transpose);
    out.f32(chain.velocity_scale);
    out.count(chain.midi.len(), MAX_DEVICES)?;
    for midi in &chain.midi {
        out.i32(midi.kind);
        out.flag(midi.bypassed);
        out.floats(&midi.params, MAX_PARAMS)?;
        out.payload(&midi.payload, None, depth)?;
    }
    out.blob(&instrument.preview)?;
    for effect in &chain.effects {
        out.blob(&effect.preview)?;
    }
    for effect in &chain.effects {
        if effect.kind >= 0 {
            out.child(effect, (effect.kind == 5).then_some(RackKind::Audio), depth)?;
        } else {
            out.u32(0);
        }
    }
    Ok(())
}

struct Writer(Vec<u8>);

impl Writer {
    fn flag(&mut self, flag: bool) {
        self.0.push(u8::from(flag));
    }

    fn u32(&mut self, value: u32) {
        self.0.extend_from_slice(&value.to_le_bytes());
    }

    fn i32(&mut self, value: i32) {
        self.0.extend_from_slice(&value.to_le_bytes());
    }

    fn i64(&mut self, value: i64) {
        self.0.extend_from_slice(&value.to_le_bytes());
    }

    fn f32(&mut self, value: f32) {
        self.0.extend_from_slice(&value.to_le_bytes());
    }

    fn count(&mut self, count: usize, max: usize) -> Result<(), RackError> {
        if count > max {
            return Err(RackError::Invalid("rack item count"));
        }
        self.u32(count as u32);
        Ok(())
    }

    fn space(&self, size: usize) -> Result<(), RackError> {
        if self.0.len().saturating_add(size) > MAX_RACK_BYTES {
            return Err(RackError::Invalid("rack state size"));
        }
        Ok(())
    }

    fn blob(&mut self, bytes: &[u8]) -> Result<(), RackError> {
        self.space(bytes.len().saturating_add(4))?;
        self.u32(bytes.len() as u32);
        self.0.extend_from_slice(bytes);
        Ok(())
    }

    fn floats(&mut self, values: &[f32], max: usize) -> Result<(), RackError> {
        self.space(values.len().saturating_mul(4).saturating_add(4))?;
        self.count(values.len(), max)?;
        for value in values {
            self.f32(*value);
        }
        Ok(())
    }

    fn child(
        &mut self,
        child: &Child,
        rack: Option<RackKind>,
        depth: usize,
    ) -> Result<(), RackError> {
        match child.stored_state() {
            Some(bytes) => self.blob(bytes),
            None => self.payload(&child.payload, rack, depth),
        }
    }

    fn payload(
        &mut self,
        payload: &Payload,
        expected: Option<RackKind>,
        depth: usize,
    ) -> Result<(), RackError> {
        match payload {
            Payload::Bytes(bytes) => self.blob(bytes),
            Payload::Rack(rack) if Some(rack.kind) == expected => {
                self.blob(&encode(rack, depth + 1)?)
            }
            Payload::Rack(_) => Err(RackError::Invalid("nested rack kind")),
        }
    }
}

impl RackState {
    pub fn replace_chain_instrument(
        &mut self,
        position: usize,
        source: Child,
    ) -> Result<(), RackError> {
        let chain = self
            .chains
            .get_mut(position)
            .ok_or(RackError::Invalid("rack chain index"))?;
        // Instrument parameters stay wired by index. Removing a source or replacing
        // a nested rack invalidates its parameter or macro namespace.
        if chain.instrument.kind < 0
            || source.kind < 0
            || chain.instrument.payload.rack().is_some()
            || source.payload.rack().is_some()
        {
            self.mappings
                .retain(|mapping| mapping.chain != position as i32 || mapping.device != -1);
        }
        chain.instrument = source;
        chain.sampler = None;
        Ok(())
    }

    /// Applies the initial macro values in the order used when Nota restores a rack.
    pub fn apply_initial_macros(&mut self) -> Result<(), RackError> {
        self.apply_macros_at_depth(0)
    }

    fn apply_macros_at_depth(&mut self, depth: usize) -> Result<(), RackError> {
        for chain in &mut self.chains {
            if let Payload::Rack(rack) = &mut chain.instrument.payload {
                if depth >= MAX_DEPTH
                    || self.kind != RackKind::Instrument
                    || chain.instrument.kind != 4
                    || rack.kind != RackKind::Drum
                {
                    return Err(RackError::Invalid("rack nesting placement"));
                }
                rack.apply_macros_at_depth(depth + 1)?;
            }
        }
        for macro_index in 0..self.macro_values.len() {
            self.apply_macro(macro_index, self.macro_values[macro_index])?;
        }
        Ok(())
    }

    pub fn apply_macro(&mut self, index: usize, value: f32) -> Result<(), RackError> {
        self.apply_macro_with_changes(index, value).map(|_| ())
    }

    /// Applies a macro and reports whether its value or a mapped target changed.
    pub fn apply_macro_with_changes(
        &mut self,
        index: usize,
        value: f32,
    ) -> Result<bool, RackError> {
        let Some(slot) = self.macro_values.get_mut(index) else {
            return Ok(false);
        };
        let mut changed = set_mapped_value(slot, value.clamp(0.0, 1.0));
        for mapping in &self.mappings {
            if mapping.macro_index != index as i32 {
                continue;
            }
            let target = mapping.value(value);
            let Ok(parameter) = usize::try_from(mapping.parameter) else {
                continue;
            };
            if !target.is_finite() {
                return Err(RackError::Invalid("macro result"));
            }
            if mapping.device == -3 {
                if parameter == 0 {
                    changed |= set_mapped_value(&mut self.selector, target.clamp(0.0, 1.0));
                }
                continue;
            }
            let Some(chain) = usize::try_from(mapping.chain)
                .ok()
                .and_then(|chain| self.chains.get_mut(chain))
            else {
                continue;
            };
            match mapping.device {
                -2 => {
                    changed |= match parameter {
                        0 => set_mapped_value(&mut chain.gain, target.clamp(0.0, 4.0)),
                        1 => set_mapped_value(&mut chain.pan, target.clamp(-1.0, 1.0)),
                        2 => set_mapped_value(
                            &mut chain.tune,
                            target.round().clamp(-48.0, 48.0) as i32,
                        ),
                        3 => set_mapped_value(&mut chain.decay, target.clamp(0.0, 1.0)),
                        _ => false,
                    };
                }
                ..=-1000 => {
                    if let Some(child) = chain
                        .midi
                        .get_mut((-1000i64 - i64::from(mapping.device)) as usize)
                    {
                        let Some(kind) =
                            ndms_midi_effects::MidiEffectKind::ALL.get(child.kind as usize)
                        else {
                            continue;
                        };
                        let Some(info) = kind.param(parameter) else {
                            continue;
                        };
                        changed |= child.params.len() <= parameter;
                        while child.params.len() <= parameter {
                            child.params.push(
                                kind.param(child.params.len())
                                    .expect("contiguous registry")
                                    .default,
                            );
                        }
                        changed |= set_mapped_value(
                            &mut child.params[parameter],
                            target.clamp(info.min, info.max),
                        );
                    }
                }
                device if device < 0 => {
                    changed |= map_instrument(&mut chain.instrument, parameter, target)?;
                }
                device => {
                    if let Some(child) = chain.effects.get_mut(device as usize) {
                        // The prepared worker owns hosted parameters and preserves opaque state.
                        if child.is_hosted_effect() {
                            continue;
                        }
                        changed |= map_audio(child, parameter, target)?;
                    }
                }
            }
        }
        Ok(changed)
    }

    /// Copies a chain and its macro targets. The copy owns all child state and is
    /// inserted directly after the source, matching the editor's positional references.
    pub fn duplicate_chain(&mut self, source: usize) -> Result<usize, RackError> {
        let limit = if self.kind == RackKind::Midi {
            MAX_MIDI_CHAINS
        } else {
            MAX_CHAINS
        };
        let source_chain = self
            .chains
            .get(source)
            .ok_or(RackError::Invalid("chain index"))?;
        if self.chains.len() >= limit {
            return Err(RackError::Invalid("rack chain capacity"));
        }
        let destination = source + 1;
        if self.kind == RackKind::Instrument
            && ((destination >= MAX_MIDI_CHAINS && !source_chain.midi.is_empty())
                || (destination < MAX_MIDI_CHAINS
                    && self
                        .chains
                        .get(MAX_MIDI_CHAINS - 1)
                        .is_some_and(|chain| !chain.midi.is_empty())))
        {
            return Err(RackError::Invalid("MIDI effect placement in rack chain"));
        }
        let copies = self
            .mappings
            .iter()
            .filter(|mapping| mapping.chain == source as i32);
        let entries: Vec<_> = copies
            .map(|mapping| MacroMapping {
                chain: destination as i32,
                ..*mapping
            })
            .collect();
        if self.mappings.len() + entries.len() > MAX_MAPPINGS {
            return Err(RackError::Invalid("rack mapping capacity"));
        }
        let copy = source_chain.clone();
        let old_chain_count = self.chains.len() as i32;
        self.chains.insert(destination, copy);
        for mapping in &mut self.mappings {
            if (destination as i32..old_chain_count).contains(&mapping.chain) {
                mapping.chain += 1;
            }
        }
        self.mappings.extend(entries);
        Ok(destination)
    }

    /// Moves a chain and returns its old-to-new permutation for project sidecars.
    pub fn move_chain(
        &mut self,
        source: usize,
        destination: usize,
    ) -> Result<Vec<Option<usize>>, RackError> {
        let remap = move_slot(&mut self.chains, source, destination)?;
        for mapping in &mut self.mappings {
            if let Some(Some(index)) = usize::try_from(mapping.chain)
                .ok()
                .and_then(|index| remap.get(index))
            {
                mapping.chain = *index as i32;
            }
        }
        Ok(remap)
    }

    /// Moves an insert in one chain and retargets macros attached to the moved slots.
    pub fn move_child(
        &mut self,
        chain: usize,
        is_midi: bool,
        slot: usize,
        index: usize,
    ) -> Result<Vec<Option<usize>>, RackError> {
        let remap = move_slot(self.child_list(chain, is_midi)?, slot, index)?;
        for mapping in &mut self.mappings {
            if mapping.chain == chain as i32
                && let Some(Some(target)) =
                    mapping_slot(mapping.device, is_midi).and_then(|slot| remap.get(slot))
            {
                mapping.device = mapping_device(*target, is_midi);
            }
        }
        Ok(remap)
    }

    /// Moves an insert and its macro targets to the end of a sibling chain.
    /// Returns the old source length and the new destination slot for project routes.
    pub fn move_child_to_chain(
        &mut self,
        source: usize,
        is_midi: bool,
        slot: usize,
        destination: usize,
    ) -> Result<(usize, usize), RackError> {
        if source == destination {
            return Err(RackError::Invalid("rack child needs another chain"));
        }
        let count = self.child_list(source, is_midi)?.len();
        let at = self.child_list(destination, is_midi)?.len();
        if slot >= count || at >= MAX_DEVICES {
            return Err(RackError::Invalid("rack child transfer index or capacity"));
        }
        self.require_unmapped_landing(destination, is_midi, at)?;
        let child = self.child_list(source, is_midi)?.remove(slot);
        self.child_list(destination, is_midi)?.push(child);
        for mapping in &mut self.mappings {
            if mapping.chain == source as i32
                && let Some(old) = mapping_slot(mapping.device, is_midi)
                && old < count
            {
                if old == slot {
                    mapping.chain = destination as i32;
                    mapping.device = mapping_device(at, is_midi);
                } else if old > slot {
                    mapping.device = mapping_device(old - 1, is_midi);
                }
            }
        }
        Ok((count, at))
    }

    /// Inserts an independent copy of a chain insert and its macro mappings.
    pub fn duplicate_child(
        &mut self,
        chain: usize,
        is_midi: bool,
        slot: usize,
        index: usize,
    ) -> Result<(), RackError> {
        let match_source = |mapping: &&MacroMapping| {
            mapping.chain == chain as i32 && mapping_slot(mapping.device, is_midi) == Some(slot)
        };
        let copied = self.mappings.iter().filter(match_source).count();
        if self.mappings.len() + copied > MAX_MAPPINGS {
            return Err(RackError::Invalid("rack mapping capacity"));
        }
        let children = self.child_list(chain, is_midi)?;
        if slot >= children.len() || index > children.len() || children.len() >= MAX_DEVICES {
            return Err(RackError::Invalid("rack child copy index or capacity"));
        }
        let old_child_count = children.len();
        children.insert(index, children[slot].clone());
        let mappings: Vec<_> = self
            .mappings
            .iter()
            .filter(match_source)
            .map(|mapping| MacroMapping {
                device: mapping_device(index, is_midi),
                ..*mapping
            })
            .collect();
        for mapping in &mut self.mappings {
            if mapping.chain == chain as i32
                && let Some(slot) = mapping_slot(mapping.device, is_midi)
                && (index..old_child_count).contains(&slot)
            {
                mapping.device = mapping_device(slot + 1, is_midi);
            }
        }
        self.mappings.extend(mappings);
        Ok(())
    }

    /// Inserts copied device state while keeping existing macro mappings on their children.
    pub fn insert_child(
        &mut self,
        chain: usize,
        is_midi: bool,
        index: usize,
        child: Child,
    ) -> Result<usize, RackError> {
        let children = self.child_list(chain, is_midi)?;
        let count = children.len();
        if index > count || count >= MAX_DEVICES {
            return Err(RackError::Invalid("rack child insert index or capacity"));
        }
        self.require_unmapped_landing(chain, is_midi, count)?;
        self.child_list(chain, is_midi)?.insert(index, child);
        for mapping in &mut self.mappings {
            if mapping.chain == chain as i32
                && let Some(slot) = mapping_slot(mapping.device, is_midi)
                && (index..count).contains(&slot)
            {
                mapping.device = mapping_device(slot + 1, is_midi);
            }
        }
        Ok(count)
    }

    fn require_unmapped_landing(
        &self,
        chain: usize,
        is_midi: bool,
        index: usize,
    ) -> Result<(), RackError> {
        if self.mappings.iter().any(|mapping| {
            mapping.chain == chain as i32 && mapping_slot(mapping.device, is_midi) == Some(index)
        }) {
            return Err(RackError::Invalid(
                "rack child landing has a dangling macro target",
            ));
        }
        Ok(())
    }

    fn child_list(&mut self, chain: usize, is_midi: bool) -> Result<&mut Vec<Child>, RackError> {
        if (is_midi
            && (!matches!(self.kind, RackKind::Instrument | RackKind::Midi)
                || chain >= MAX_MIDI_CHAINS))
            || (!is_midi && self.kind == RackKind::Midi)
        {
            return Err(RackError::Invalid("rack child placement"));
        }
        let chain = self
            .chains
            .get_mut(chain)
            .ok_or(RackError::Invalid("chain index"))?;
        Ok(if is_midi {
            &mut chain.midi
        } else {
            &mut chain.effects
        })
    }
}

fn move_slot<T>(
    items: &mut Vec<T>,
    source: usize,
    destination: usize,
) -> Result<Vec<Option<usize>>, RackError> {
    let length = items.len();
    if source >= length || destination >= length {
        return Err(RackError::Invalid("rack move index"));
    }
    let remap = (0..length)
        .map(|index| {
            Some(if index == source {
                destination
            } else if source < index && index <= destination {
                index - 1
            } else if destination <= index && index < source {
                index + 1
            } else {
                index
            })
        })
        .collect();
    let item = items.remove(source);
    items.insert(destination, item);
    Ok(remap)
}

fn mapping_slot(device: i32, is_midi: bool) -> Option<usize> {
    if is_midi {
        usize::try_from(-1000 - i64::from(device)).ok()
    } else {
        usize::try_from(device).ok()
    }
}

fn mapping_device(slot: usize, is_midi: bool) -> i32 {
    if is_midi {
        -1000 - slot as i32
    } else {
        slot as i32
    }
}

fn set_mapped_value<T: PartialEq>(slot: &mut T, value: T) -> bool {
    let changed = *slot != value;
    *slot = value;
    changed
}

fn map_audio(child: &mut Child, parameter: usize, target: f32) -> Result<bool, RackError> {
    let Some(params) = ndms_effects::builtin_parameters(child.kind as u32) else {
        return if child.plugin_id.is_empty() || child.bypassed {
            Ok(false)
        } else {
            Err(RackError::Unsupported("hosted effect macro"))
        };
    };
    let Some(info) = params.get(parameter) else {
        return Ok(false);
    };
    // A macro leaves a latency control at its saved value (Device.h:117).
    if !ndms_effects::builtin_parameter_mappable_with(child.kind as u32, parameter) {
        return Ok(false);
    }
    let extended = child.params.len() <= parameter;
    while child.params.len() <= parameter {
        child.params.push(params[child.params.len()].default);
    }
    Ok(extended
        | set_mapped_value(
            &mut child.params[parameter],
            target.clamp(info.minimum, info.maximum),
        ))
}

/// Byte offset of the append-only parameter words after a native Sampler program.
pub(crate) fn default_sampler_program() -> [u8; 48] {
    let mut header = [0; 48];
    header[..4].copy_from_slice(b"SLC2");
    header[8..12].copy_from_slice(&36u32.to_le_bytes());
    header[24..28].copy_from_slice(&16u32.to_le_bytes());
    header[32..36].copy_from_slice(&0.001f32.to_le_bytes());
    header[36..40].copy_from_slice(&0.001f32.to_le_bytes());
    header
}

pub fn sampler_parameter_start(data: &[u8]) -> Option<usize> {
    let word = |offset: usize| {
        Some(u32::from_le_bytes(data.get(offset..offset + 4)?.try_into().ok()?) as usize)
    };
    let (header, warp_count) = match data.get(..4)? {
        b"SLC1" => (24, 0),
        b"SLC2" => (48, word(28)?),
        _ => return None,
    };
    let cuts = word(12)?;
    if cuts > 63 || warp_count > 64 {
        return None;
    }
    let start = header + cuts * 8 + warp_count * 16;
    (start <= data.len()).then_some(start)
}

fn map_instrument(child: &mut Child, parameter: usize, target: f32) -> Result<bool, RackError> {
    let payload = match &mut child.payload {
        Payload::Rack(rack) => return rack.apply_macro_with_changes(parameter, target),
        Payload::Bytes(bytes) => bytes,
    };
    if child.kind == -1 {
        return Ok(false);
    }
    let registration = ndms_instruments::REGISTRATIONS
        .iter()
        .find(|part| part.kind == child.kind)
        .ok_or(RackError::Unsupported("macro target instrument"))?;
    let Some(_) = registration.parameters.get(parameter) else {
        return Ok(false);
    };
    if matches!(child.kind, 5 | 12 | 17 | 18) {
        let updated = ndms_instruments::with_parameter_value(
            child.kind,
            (!payload.is_empty()).then_some(payload.as_slice()),
            parameter,
            target.clamp(0.0, 1.0),
        )
        .map_err(|_| RackError::Invalid("macro target instrument state"))?;
        return Ok(set_mapped_value(payload, updated));
    }
    let start = match child.kind {
        1 => {
            if payload.is_empty() {
                payload.extend_from_slice(&default_sampler_program());
            }
            sampler_parameter_start(payload)
                .ok_or(RackError::Invalid("macro target sampler state"))?
        }
        0 | 2 | 6..=11 | 13..=16 => 0,
        _ => {
            return Err(RackError::Unsupported(
                "macro target instrument state layout",
            ));
        }
    };
    let param_bytes = payload.len() - start;
    if !param_bytes.is_multiple_of(4) || param_bytes > registration.parameters.len() * 4 {
        return Err(RackError::Invalid("macro target instrument parameters"));
    }
    let offset = start + parameter * 4;
    let extended = payload.len() <= offset;
    while payload.len() <= offset {
        payload.extend_from_slice(
            &registration.parameters[(payload.len() - start) / 4]
                .default
                .to_le_bytes(),
        );
    }
    let bytes = &mut payload[offset..offset + 4];
    let value = target.clamp(0.0, 1.0).to_le_bytes();
    let changed = extended || bytes != value;
    bytes.copy_from_slice(&value);
    Ok(changed)
}
