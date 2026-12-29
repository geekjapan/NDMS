// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

mod cache;
pub(crate) use cache::AuditionCache;

use std::collections::{BTreeMap, HashMap};
use std::ffi::{CStr, c_char};
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

use ndms_effects::{Effect, ProcessContext, Sidechain, builtin_parameters};
use ndms_instruments::{Instrument, REGISTRATIONS, Registration};
use ndms_media::Audio;
use ndms_midi::{MidiEvent, MidiEventKind};
use ndms_midi_effects::{MidiChain, MidiEffectKind};
use ndms_project::ProjectDocument;
use ndms_transport::TempoMap;
use serde_json::json;

use crate::guarded;

const BLOCK: usize = 256;
const MAX_EVENTS: usize = 1024;
const MAX_NOTES: usize = 1_000_000;
const MAX_FRAMES: usize = 32 * 1024 * 1024;
const MAX_STATE: usize = 128 * 1024 * 1024;
const MAX_SOURCE_CACHE: usize = 24;
const SAMPLER: i32 = 1;
const AURORA: i32 = 5;
const GRAIN: i32 = 10;
const RHYTHM: i32 = 12;
const MOSAIC: i32 = 17;
const TWIN: i32 = 18;

#[repr(C)]
pub struct NotaAudition {
    _opaque: [u8; 0],
}

#[derive(Clone, Copy)]
#[repr(C)]
pub struct NotaAuditionNote {
    pub start_beat: f64,
    pub length_beats: f64,
    pub pitch: i32,
    pub velocity: f32,
}

const _: () = {
    use std::mem::{align_of, offset_of, size_of};

    assert!(offset_of!(NotaAuditionNote, start_beat) == 0);
    assert!(offset_of!(NotaAuditionNote, length_beats) == 8);
    assert!(offset_of!(NotaAuditionNote, pitch) == 16);
    assert!(offset_of!(NotaAuditionNote, velocity) == 20);
    assert!(size_of::<NotaAuditionNote>() == 24);
    assert!(align_of::<NotaAuditionNote>() == align_of::<f64>());
};

struct Handle {
    cancelled: AtomicBool,
    rig: Mutex<Rig>,
}

static NEXT_HANDLE: AtomicUsize = AtomicUsize::new(1);
static HANDLES: LazyLock<Mutex<HashMap<usize, Arc<Handle>>>> = LazyLock::new(Default::default);
type SourceCache = BTreeMap<(String, u32), Arc<Audio>>;
static SOURCES: LazyLock<Mutex<SourceCache>> = LazyLock::new(Default::default);

type Frame = [f32; 2];

struct Rig {
    rate: u32,
    voice: Option<Voice>,
    effects: Vec<AudioEffect>,
    midi: Vec<MidiSettings>,
    source: Option<Arc<Audio>>,
    mixing: Option<Arc<Audio>>,
    rendered: Option<Arc<Audio>>,
}

enum Voice {
    Instrument {
        settings: Box<InstrumentSettings>,
        processor: Instrument,
    },
    Kit(Kit),
}

#[derive(Clone)]
struct InstrumentSettings {
    registration: &'static Registration,
    state: Option<Arc<[u8]>>,
    sample: Option<(Arc<Audio>, u8)>,
    grain_path: Option<(PathBuf, u8)>,
    document: ProjectDocument,
}

struct AudioEffect {
    kind: u32,
    processor: Effect,
}

struct MidiSettings {
    kind: MidiEffectKind,
    params: Vec<f32>,
}

struct Kit {
    pads: Vec<Pad>,
}

struct Pad {
    note: u8,
    audio: Audio,
    gain: Frame,
    choke: i32,
    effects: Vec<AudioEffect>,
    play: Option<PadPlay>,
    quiet: usize,
}

struct PadPlay {
    position: f64,
    velocity: f32,
    fade: f32,
    fade_step: f32,
}

impl Rig {
    fn new(rate: u32) -> Self {
        Self {
            rate,
            voice: None,
            effects: Vec::new(),
            midi: Vec::new(),
            source: None,
            mixing: None,
            rendered: None,
        }
    }

    fn set_instrument(&mut self, kind: i32) -> Option<()> {
        let registration = REGISTRATIONS
            .iter()
            .find(|registration| registration.kind == kind)?;
        let settings = InstrumentSettings {
            registration,
            state: None,
            sample: (kind == SAMPLER).then(|| (Arc::new(keys_tone(self.rate)), 60)),
            grain_path: None,
            document: ProjectDocument::new(),
        };
        self.replace_instrument(settings)
    }

    fn instrument(&self) -> Option<&InstrumentSettings> {
        match self.voice.as_ref()? {
            Voice::Instrument { settings, .. } => Some(settings),
            Voice::Kit(_) => None,
        }
    }

    fn replace_instrument(&mut self, settings: InstrumentSettings) -> Option<()> {
        let processor = settings.prepare(self.rate)?;
        self.voice = Some(Voice::Instrument {
            settings: Box::new(settings),
            processor,
        });
        Some(())
    }

    fn set_sampler(&mut self, path: &str, root: i32) -> Option<()> {
        let mut next = self.instrument()?.clone();
        let root = root.clamp(0, 127) as u8;
        match next.registration.kind {
            SAMPLER => {
                if path.is_empty() {
                    next.sample = Some((Arc::new(keys_tone(self.rate)), 60));
                    return self.replace_instrument(next);
                }
                let sample = read_audio(path);
                let loaded = sample.is_some();
                next.sample = Some(match sample {
                    Some(audio) => (Arc::new(audio), root),
                    None => (Arc::new(keys_tone(self.rate)), 60),
                });
                self.replace_instrument(next)?;
                loaded.then_some(())
            }
            GRAIN => {
                let canonical = Path::new(path).canonicalize().ok()?;
                next.document = ProjectDocument::new()
                    .with_sample_file(canonical.parent()?, &canonical)
                    .ok()?;
                next.grain_path = Some((canonical, root));
                self.replace_instrument(next)
            }
            _ => None,
        }
    }

    fn set_state(&mut self, bytes: &[u8]) -> Option<()> {
        let mut next = self.instrument()?.clone();
        if bytes.is_empty() {
            return Some(());
        }
        if next.registration.kind == MOSAIC {
            let (parameters, text) = mosaic_parts(bytes)?;
            let (document, program) = mosaic_program(text)?;
            next.document = document;
            next.state = Some(mosaic_state(parameters, &program)?.into());
        } else {
            next.state = Some(Arc::from(bytes));
        }
        self.replace_instrument(next)
    }

    fn set_mosaic(&mut self, text: &str) -> Option<()> {
        let mut next = self.instrument()?.clone();
        if next.registration.kind != MOSAIC {
            return None;
        }
        let parameters = next.state.as_ref().map_or(Some(&[][..]), |state| {
            mosaic_parts(state).map(|(parameters, _)| parameters)
        })?;
        let (document, program) = mosaic_program(text)?;
        next.document = document;
        next.state = Some(mosaic_state(parameters, &program)?.into());
        self.replace_instrument(next)
    }

    fn add_source(&mut self, part: &Audio, gain: f32) -> Option<()> {
        if !gain.is_finite() {
            return None;
        }
        let mut audio = self.mixing.as_deref().cloned().unwrap_or_else(|| Audio {
            sample_rate: self.rate,
            frames: Vec::new(),
        });
        if part.frames.len() > audio.frames.len() {
            audio
                .frames
                .try_reserve(part.frames.len() - audio.frames.len())
                .ok()?;
            audio.frames.resize(part.frames.len(), [0.0; 2]);
        }
        for (out, frame) in audio.frames.iter_mut().zip(&part.frames) {
            for channel in 0..2 {
                out[channel] += frame[channel] * gain;
                if !out[channel].is_finite() {
                    return None;
                }
            }
        }
        let audio = Arc::new(audio);
        self.mixing = Some(Arc::clone(&audio));
        self.source = Some(audio);
        Some(())
    }

    fn set_source_file(&mut self, path: &str, seconds: f64) -> Option<()> {
        let input = read_audio(path)?;
        let limit = checked_frames(seconds.max(0.5) * f64::from(self.rate))?;
        let ratio = f64::from(input.sample_rate) / f64::from(self.rate);
        let count = ((input.frames.len() as f64 / ratio) as usize).min(limit);
        if count == 0 {
            return None;
        }
        let mut frames = Vec::new();
        frames.try_reserve_exact(count).ok()?;
        frames.extend((0..count).map(|i| interpolate(&input.frames, i as f64 * ratio)));
        self.source = Some(Arc::new(Audio {
            sample_rate: self.rate,
            frames,
        }));
        Some(())
    }

    fn cache_source(&mut self, key: &str, target: f32) -> Option<()> {
        if !target.is_finite() {
            return None;
        }
        let mut audio = self.mixing.as_deref()?.clone();
        let peak = max_peak(&audio.frames);
        if peak > 1e-6 && target > 0.0 {
            scale(&mut audio.frames, target / peak);
        }
        let mut cache = SOURCES.lock().ok()?;
        let key = (key.to_owned(), self.rate);
        if cache.len() >= MAX_SOURCE_CACHE && !cache.contains_key(&key) {
            cache.pop_first();
        }
        let audio = Arc::new(audio);
        cache.insert(key, Arc::clone(&audio));
        self.source = Some(audio);
        self.mixing = None;
        Some(())
    }

    fn use_cached_source(&mut self, key: &str) -> Option<()> {
        self.source = Some(
            SOURCES
                .lock()
                .ok()?
                .get(&(key.to_owned(), self.rate))?
                .clone(),
        );
        self.mixing = None;
        Some(())
    }

    fn kit(&mut self) -> Option<&mut Kit> {
        match self.voice.as_mut()? {
            Voice::Kit(kit) => Some(kit),
            Voice::Instrument { .. } => None,
        }
    }
}

impl InstrumentSettings {
    fn prepare(&self, rate: u32) -> Option<Instrument> {
        if let Some((audio, root)) = &self.sample {
            return Instrument::prepare_embedded_sampler(
                audio.as_ref().clone(),
                *root,
                false,
                self.state.as_deref(),
                rate,
            )
            .ok();
        }
        let data = if let Some((path, root)) = &self.grain_path {
            json!({"kind":self.registration.kind, "sampler":{"sample":path,"rootNote":root}})
        } else {
            json!({"kind":self.registration.kind})
        };
        Instrument::prepare_with_state(&self.document, &data, self.state.as_deref(), rate).ok()
    }

    fn set_parameter(&mut self, id: &str, value: f32) -> Option<()> {
        if !value.is_finite() {
            return None;
        }
        let index = self
            .registration
            .parameters
            .iter()
            .position(|parameter| parameter.id == id)?;
        let full = self.registration.parameters.len();
        let current = self.state.as_deref().unwrap_or_default();
        let upgraded;
        let current = if self.registration.kind == RHYTHM && !current.starts_with(b"RTH4") {
            upgraded = rhythm_state(self.registration, current)?;
            upgraded.as_slice()
        } else if self.registration.kind == TWIN
            && read_u32(current, 4) == Some(full.checked_sub(36)?)
        {
            upgraded = twin_state(self.registration, current)?;
            upgraded.as_slice()
        } else {
            current
        };
        let (offset, count) = match self.registration.kind {
            SAMPLER if current.is_empty() => (24, None),
            SAMPLER => (sampler_offset(current)?, None),
            MOSAIC if current.is_empty() => (12, Some(0)),
            MOSAIC => (12, Some(read_u32(current, 8)?)),
            TWIN if current.is_empty() => (8, Some(0)),
            TWIN => (8, Some(read_u32(current, 4)?)),
            RHYTHM => (4, Some(full)),
            AURORA if current.ends_with(b"AWT1") => {
                let footer = current.len().checked_sub(8)?;
                let prefix = footer.checked_sub(read_u32(current, footer)?)?;
                (0, Some(prefix / 4))
            }
            _ => (0, None),
        };
        let mut bytes = if current.is_empty() {
            match self.registration.kind {
                SAMPLER => {
                    let mut header = vec![0; offset];
                    header[..4].copy_from_slice(b"SLC1");
                    header[8..12].copy_from_slice(&36_u32.to_le_bytes());
                    header
                }
                MOSAIC => mosaic_state(&[], "")?,
                TWIN => b"TWN1\0\0\0\0".to_vec(),
                _ => Vec::new(),
            }
        } else {
            current.to_vec()
        };
        let old = count.unwrap_or_else(|| bytes.len().saturating_sub(offset) / 4);
        if old > self.registration.parameters.len() {
            return None;
        }
        let end = offset + old * 4;
        if bytes.len() < end {
            return None;
        }
        // Full control prefixes avoid the legacy layouts selected by partial parameter counts.
        let defaults = self.registration.parameters[old..]
            .iter()
            .flat_map(|param| param.default.to_le_bytes());
        bytes.splice(end..end, defaults);
        bytes[offset + index * 4..offset + (index + 1) * 4]
            .copy_from_slice(&value.clamp(0.0, 1.0).to_le_bytes());
        match self.registration.kind {
            MOSAIC => bytes[8..12].copy_from_slice(&(full as u32).to_le_bytes()),
            TWIN => bytes[4..8].copy_from_slice(&(full as u32).to_le_bytes()),
            _ => {}
        }
        self.state = Some(bytes.into());
        Some(())
    }
}

impl AudioEffect {
    fn new(kind: i32, rate: u32) -> Option<Self> {
        let id = u32::try_from(kind).ok()?;
        let processor = Effect::prepare(&json!({"builtinKind": id}), rate, BLOCK).ok()?;
        Some(Self {
            kind: id,
            processor,
        })
    }

    fn param(&mut self, name: &str, value: f32) -> Option<()> {
        if !value.is_finite() {
            return None;
        }
        let index = builtin_parameters(self.kind)?
            .iter()
            .position(|param| param.name == name)? as u32;
        if !self.processor.supports_parameter(index) {
            return None;
        }
        self.processor.set_parameter(index, value);
        Some(())
    }
}

impl MidiSettings {
    fn new(kind: i32) -> Option<Self> {
        let kind = MidiEffectKind::ALL
            .into_iter()
            .find(|found| *found as i32 == kind)?;
        let params = (0..kind.param_count())
            .map(|i| kind.param(i).map(|p| p.default))
            .collect::<Option<Vec<_>>>()?;
        Some(Self { kind, params })
    }

    fn param(&mut self, name: &str, value: f32) -> Option<()> {
        if !value.is_finite() {
            return None;
        }
        let (index, spec) = (0..self.params.len()).find_map(|i| {
            self.kind
                .param(i)
                .filter(|param| param.name == name)
                .map(|param| (i, param))
        })?;
        self.params[index] = value.clamp(spec.min, spec.max);
        Some(())
    }
}

fn read_u32(bytes: &[u8], offset: usize) -> Option<usize> {
    Some(u32::from_le_bytes(bytes.get(offset..offset + 4)?.try_into().ok()?) as usize)
}

fn sampler_offset(bytes: &[u8]) -> Option<usize> {
    let cuts = read_u32(bytes, 12)?.checked_mul(8)?;
    let (header, warp): (usize, usize) = match bytes.get(..4)? {
        b"SLC1" => (24, 0),
        b"SLC2" => (48, read_u32(bytes, 28)?.checked_mul(16)?),
        _ => return None,
    };
    header.checked_add(cuts)?.checked_add(warp)
}

fn rhythm_state(registration: &Registration, current: &[u8]) -> Option<Vec<u8>> {
    const PADS: usize = 8;
    const STEPS: usize = 16;
    const BANKS: usize = 4;
    let full = registration.parameters.len();
    let (prefix, bank, tail) = match current.get(..4) {
        None if current.is_empty() => (&[][..], 0, None),
        tag => {
            let count = match tag? {
                b"RTH1" => full - 35,
                b"RTH2" => full - 10,
                b"RTH3" => full - 2,
                _ => return None,
            };
            let end = 4 + count * 4;
            (current.get(4..end)?, *current.get(end)?, current.get(end..))
        }
    };
    let mut state = b"RTH4".to_vec();
    state.extend(prefix);
    for (index, param) in registration
        .parameters
        .iter()
        .enumerate()
        .skip(prefix.len() / 4)
    {
        let value = if index == full - 2 {
            f32::from(bank.min(3)) / 3.0
        } else {
            param.default
        };
        state.extend(value.to_le_bytes());
    }
    if let Some(tail) = tail {
        state.extend(tail);
    } else {
        let selection = state.len();
        state.resize(selection + 4 + BANKS * PADS * STEPS * 3, 0);
        let pattern = selection + 4;
        for step in (0..STEPS).step_by(4) {
            state[pattern + step * 3..][..3].copy_from_slice(&[1, 200, 0]);
            let hat = pattern + (4 * STEPS + step + 2) * 3;
            state[hat..hat + 3].copy_from_slice(&[1, 150, 0]);
        }
    }
    Some(state)
}

fn twin_state(registration: &Registration, current: &[u8]) -> Option<Vec<u8>> {
    const GLOBALS: usize = 21;
    const PART_HEAD: usize = 144;
    const OLD_SIDE: usize = 164;
    const SIDE: usize = 173;
    const OLD_PART: usize = PART_HEAD + 2 * OLD_SIDE;
    const PART: usize = PART_HEAD + 2 * SIDE;
    let count = read_u32(current, 4)?;
    let end = 8 + count * 4;
    let mut values: Vec<_> = registration
        .parameters
        .iter()
        .map(|param| param.default.to_le_bytes())
        .collect();
    for (index, parameter) in current.get(8..end)?.chunks_exact(4).enumerate() {
        let target = if index < GLOBALS {
            index
        } else {
            let part = (index - GLOBALS) / OLD_PART;
            let local = (index - GLOBALS) % OLD_PART;
            let offset = if local < PART_HEAD {
                local
            } else {
                let side = (local - PART_HEAD) / OLD_SIDE;
                PART_HEAD + side * SIDE + (local - PART_HEAD) % OLD_SIDE
            };
            GLOBALS + part * PART + offset
        };
        values.get_mut(target)?.copy_from_slice(parameter);
    }
    let mut state = b"TWN1".to_vec();
    state.extend((values.len() as u32).to_le_bytes());
    state.extend(values.into_iter().flatten());
    state.extend(current.get(end..)?);
    Some(state)
}

fn mosaic_parts(state: &[u8]) -> Option<(&[u8], &str)> {
    if state.get(..8)? != b"MOSC\x01\0\0\0" {
        return None;
    }
    let end = 12 + read_u32(state, 8)?.checked_mul(4)?;
    let text = state.get(end + 4..)?;
    if read_u32(state, end)? != text.len() {
        return None;
    }
    Some((state.get(12..end)?, std::str::from_utf8(text).ok()?))
}

fn mosaic_state(parameters: &[u8], text: &str) -> Option<Vec<u8>> {
    let size = u32::try_from(text.len()).ok()?;
    if text.len() > MAX_STATE {
        return None;
    }
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(16 + parameters.len() + text.len())
        .ok()?;
    bytes.extend(b"MOSC\x01\0\0\0");
    bytes.extend(((parameters.len() / 4) as u32).to_le_bytes());
    bytes.extend(parameters);
    bytes.extend(size.to_le_bytes());
    bytes.extend(text.as_bytes());
    Some(bytes)
}

fn mosaic_program(text: &str) -> Option<(ProjectDocument, String)> {
    let mut document = ProjectDocument::new();
    let mut output = String::new();
    for line in text.split_inclusive('\n') {
        let mut fields = line.split_ascii_whitespace();
        if fields.next() != Some("file") {
            output.push_str(line);
            continue;
        }
        let source = fields.next()?;
        let reference = decode_path(source)?;
        let path = Path::new(reference.strip_prefix("samples:").unwrap_or(&reference));
        let canonical = path.canonicalize().ok()?;
        document = document
            .with_sample_file(canonical.parent()?, &canonical)
            .ok()?;
        let record = line.trim_start().strip_prefix("file")?.trim_start();
        let remainder = record.get(source.len()..)?;
        output.push_str("file ");
        for character in canonical.to_str()?.chars() {
            match character {
                '%' => output.push_str("%25"),
                character if character.is_ascii_whitespace() => {
                    use std::fmt::Write as _;
                    write!(output, "%{:02X}", character as u32).ok()?;
                }
                character => output.push(character),
            }
        }
        output.push_str(remainder);
    }
    Some((document, output))
}

fn decode_path(encoded: &str) -> Option<String> {
    let mut bytes = encoded.as_bytes();
    let mut result = Vec::with_capacity(bytes.len());
    while let [byte, rest @ ..] = bytes {
        if let [b'%', hi, lo, tail @ ..] = bytes
            && let (Some(hi), Some(lo)) = ((*hi as char).to_digit(16), (*lo as char).to_digit(16))
        {
            result.push((hi * 16 + lo) as u8);
            bytes = tail;
        } else {
            result.push(*byte);
            bytes = rest;
        }
    }
    String::from_utf8(result).ok()
}

fn keys_tone(rate: u32) -> Audio {
    let rate_f64 = f64::from(rate);
    let frames = (0..(2.2 * rate_f64) as usize)
        .map(|index| {
            let t = index as f64 / rate_f64;
            let sample: f64 = (1..=8)
                .map(|harmonic| {
                    let k = f64::from(harmonic);
                    (std::f64::consts::TAU * 261.625_565_3 * k * (1.0 + 0.0004 * k * k) * t).sin()
                        * (-t * (1.2 + 0.9 * k)).exp()
                        / k
                })
                .sum();
            [(sample * 0.42 * (t / 0.004).min(1.0)) as f32; 2]
        })
        .collect();
    Audio {
        sample_rate: rate,
        frames,
    }
}

fn read_audio(path: &str) -> Option<Audio> {
    // Nota auditions what it can read of a damaged file (AudioFile.cpp 56-78).
    let audio = ndms_import::decode_preview(Path::new(path), MAX_FRAMES, || false)
        .ok()?
        .audio;
    (!audio.frames.is_empty()).then_some(audio)
}

fn interpolate(frames: &[Frame], position: f64) -> Frame {
    let index = position as usize;
    let fraction = (position - index as f64) as f32;
    let from = frames.get(index).copied().unwrap_or([0.0; 2]);
    let to = frames.get(index + 1).copied().unwrap_or([0.0; 2]);
    std::array::from_fn(|channel| from[channel] + (to[channel] - from[channel]) * fraction)
}

fn max_peak(frames: &[Frame]) -> f32 {
    frames
        .iter()
        .flatten()
        .fold(0.0_f32, |peak, sample| peak.max(sample.abs()))
}

fn scale(frames: &mut [Frame], gain: f32) {
    for sample in frames.iter_mut().flatten() {
        *sample *= gain;
    }
}

fn checked_frames(value: f64) -> Option<usize> {
    (value.is_finite() && (0.0..=MAX_FRAMES as f64).contains(&value)).then_some(value as usize)
}

struct Scheduled {
    frame: i64,
    event: MidiEvent,
}

fn schedule(notes: &[NotaAuditionNote], samples_per_beat: f64) -> Option<Vec<Scheduled>> {
    let mut timeline = Vec::new();
    timeline.try_reserve_exact(notes.len() * 2).ok()?;
    for (index, note) in notes.iter().enumerate() {
        let Ok(pitch) = u8::try_from(note.pitch) else {
            continue;
        };
        if pitch > 127
            || !note.velocity.is_finite()
            || !note.start_beat.is_finite()
            || !note.length_beats.is_finite()
            || note.length_beats <= 0.0
        {
            continue;
        }
        let velocity = (note.velocity.clamp(0.0, 1.0) * 127.0).round() as u8;
        let on = (note.start_beat * samples_per_beat).round() as i64;
        let off = ((note.start_beat + note.length_beats) * samples_per_beat).round() as i64;
        let note_id = index as u64 + 1;
        let event = |kind| MidiEvent {
            frame_offset: 0,
            role: 0,
            track: 0,
            channel: 0,
            kind,
        };
        timeline.push(Scheduled {
            frame: on,
            event: event(MidiEventKind::NoteOn {
                note_id,
                pitch,
                velocity: ndms_midi::normalized_velocity(velocity),
            }),
        });
        timeline.push(Scheduled {
            frame: off.max(on.saturating_add(1)),
            event: event(MidiEventKind::NoteOff {
                note_id,
                pitch,
                velocity: 0,
            }),
        });
    }
    timeline.sort_by_key(|item| {
        (
            item.frame,
            matches!(item.event.kind, MidiEventKind::NoteOn { .. }),
        )
    });
    Some(timeline)
}

impl Rig {
    fn render(
        &mut self,
        notes: &[NotaAuditionNote],
        bpm: f64,
        phrase_beats: f64,
        max_tail: f64,
        rolling: bool,
        cancelled: &AtomicBool,
    ) -> Option<usize> {
        if cancelled.load(Ordering::Relaxed)
            || (self.voice.is_none() && self.source.is_none())
            || !bpm.is_finite()
            || !phrase_beats.is_finite()
            || !max_tail.is_finite()
        {
            return None;
        }
        let rate = f64::from(self.rate);
        let bpm = if bpm <= 0.0 { 120.0 } else { bpm };
        let spb = rate * 60.0 / bpm;
        let source = self
            .source
            .as_deref()
            .map_or(&[][..], |audio| audio.frames.as_slice());
        let phrase = checked_frames((phrase_beats.max(0.0) * spb).ceil())?.max(source.len());
        let limit = phrase.checked_add(checked_frames(max_tail.max(0.0) * rate)?)?;
        if limit == 0 || limit > MAX_FRAMES {
            return None;
        }

        let timeline = if self.voice.is_some() {
            schedule(notes, spb)?
        } else {
            Vec::new()
        };
        let mut midi = if !self.midi.is_empty() && self.voice.is_some() {
            let tempo = TempoMap::constant(bpm).ok()?;
            let effects: Vec<_> = self
                .midi
                .iter()
                .map(|effect| json!({"kind":effect.kind as u8, "params":effect.params}))
                .collect();
            Some(MidiChain::prepare(&json!({"midiEffects":effects}), self.rate, &tempo).ok()?)
        } else {
            None
        };

        let mut output = Vec::new();
        output.try_reserve_exact(limit).ok()?;
        let mut events = Vec::with_capacity(MAX_EVENTS);
        let mut transformed = Vec::with_capacity(MAX_EVENTS);
        let mut next = 0;
        let (mut quiet, mut last_loud, mut ended_quiet) = (0, 0, false);
        for start in (0..limit).step_by(BLOCK) {
            if cancelled.load(Ordering::Relaxed) {
                return None;
            }
            let end = (start + BLOCK).min(limit);
            let mut samples = [[0.0; 2]; BLOCK];
            let block = &mut samples[..end - start];
            let beat = start as f64 / spb;
            if let Some(voice) = &mut self.voice {
                events.clear();
                while let Some(item) = timeline.get(next).filter(|item| item.frame < end as i64) {
                    if events.len() < MAX_EVENTS {
                        events.push(MidiEvent {
                            frame_offset: item.frame.saturating_sub(start as i64).max(0) as u32,
                            ..item.event
                        });
                    }
                    next += 1;
                }
                let playback = if let Some(midi) = &mut midi {
                    transformed.clear();
                    midi.process_limited(
                        start as u64,
                        block.len() as u32,
                        &events,
                        MAX_EVENTS,
                        |id| {
                            let index = usize::try_from(id.checked_sub(1)?).ok()?;
                            notes.get(index).map(|note| note.length_beats)
                        },
                        |event| transformed.push(event),
                    );
                    transformed.sort_by_key(|event| {
                        (
                            event.frame_offset,
                            matches!(event.kind, MidiEventKind::NoteOn { .. }),
                        )
                    });
                    &transformed
                } else {
                    &events
                };
                match voice {
                    Voice::Instrument { processor, .. } => {
                        processor.set_transport(beat, spb, rolling);
                        processor.process(block, playback);
                    }
                    Voice::Kit(kit) => kit.process(block, playback, self.rate, start, bpm),
                }
            }
            if start < source.len() {
                for (frame, sampled) in block.iter_mut().zip(&source[start..]) {
                    frame[0] += sampled[0];
                    frame[1] += sampled[1];
                }
            }
            let mut key = [[0.0; 2]; BLOCK];
            key[..block.len()].copy_from_slice(block);
            let context = ProcessContext {
                start_frame: start as u64,
                beat,
                bpm,
                playing: true,
                beats_per_bar: 4.0,
                sidechain: Some(Sidechain {
                    frames: &key[..block.len()],
                    gain_db: 0.0,
                    mix: 1.0,
                }),
            };
            for effect in &mut self.effects {
                effect.processor.process(block, context);
            }
            for sample in block.iter_mut().flatten() {
                if !sample.is_finite() {
                    *sample = 0.0;
                }
            }
            if max_peak(block) > 1e-4 {
                quiet = 0;
                last_loud = end;
            } else {
                quiet += block.len();
            }
            output.extend_from_slice(block);
            if end >= phrase && quiet >= (0.25 * rate) as usize {
                ended_quiet = true;
                break;
            }
        }

        if ended_quiet {
            output.truncate(last_loud + (0.05 * rate) as usize);
        } else {
            let fade = output.len().min((0.3 * rate) as usize);
            for (index, frame) in output.iter_mut().rev().take(fade).enumerate() {
                let gain = index as f32 / fade as f32;
                frame[0] *= gain;
                frame[1] *= gain;
            }
        }
        if output.is_empty() || cancelled.load(Ordering::Relaxed) {
            return None;
        }
        let peak = max_peak(&output);
        if peak > 0.977 {
            scale(&mut output, 0.977 / peak);
        }
        let count = output.len();
        self.rendered = Some(Arc::new(Audio {
            sample_rate: self.rate,
            frames: output,
        }));
        Some(count)
    }
}

impl Kit {
    fn note_on(&mut self, note: u8, velocity: f32, rate: u32) {
        for index in 0..self.pads.len() {
            if self.pads[index].note != note {
                continue;
            }
            let group = self.pads[index].choke;
            if group > 0 {
                for (other, pad) in self.pads.iter_mut().enumerate() {
                    if other != index
                        && pad.choke == group
                        && let Some(play) = &mut pad.play
                    {
                        play.fade_step = 1.0 / (0.005 * rate as f32);
                    }
                }
            }
            let pad = &mut self.pads[index];
            pad.play = Some(PadPlay {
                position: 0.0,
                velocity,
                fade: 1.0,
                fade_step: 0.0,
            });
            pad.quiet = 0;
        }
    }

    fn process(
        &mut self,
        output: &mut [Frame],
        events: &[MidiEvent],
        rate: u32,
        start: usize,
        bpm: f64,
    ) {
        let mut cursor = 0;
        for event in events {
            let end = (event.frame_offset as usize).min(output.len());
            if end > cursor {
                self.render_pads(&mut output[cursor..end], rate, start + cursor, bpm);
                cursor = end;
            }
            if let MidiEventKind::NoteOn {
                pitch, velocity, ..
            } = event.kind
            {
                self.note_on(pitch, velocity, rate);
            }
        }
        if cursor < output.len() {
            self.render_pads(&mut output[cursor..], rate, start + cursor, bpm);
        }
    }

    fn render_pads(&mut self, output: &mut [Frame], rate: u32, start: usize, bpm: f64) {
        const IDLE: usize = 48_000;
        let context = ProcessContext {
            start_frame: start as u64,
            beat: start as f64 * bpm / (f64::from(rate) * 60.0),
            bpm,
            playing: true,
            beats_per_bar: 4.0,
            sidechain: None,
        };
        for pad in &mut self.pads {
            if pad.play.is_none() && pad.quiet >= IDLE {
                continue;
            }
            let mut scratch = [[0.0; 2]; BLOCK];
            let block = &mut scratch[..output.len()];
            let sounding = pad.play.is_some();
            let ratio = f64::from(pad.audio.sample_rate) / f64::from(rate);
            if let Some(play) = &mut pad.play {
                for frame in block.iter_mut() {
                    if play.position as usize >= pad.audio.frames.len() || play.fade <= 0.0 {
                        pad.play = None;
                        break;
                    }
                    mapped_frame(frame, &pad.audio.frames, play);
                    play.position += ratio;
                    play.fade -= play.fade_step;
                }
            }
            for effect in &mut pad.effects {
                effect.processor.process(block, context);
            }
            scale_channels(block, pad.gain);
            pad.quiet = if sounding || max_peak(block) > 1e-5 {
                0
            } else {
                pad.quiet + output.len()
            };
            for (out, frame) in output.iter_mut().zip(block) {
                out[0] += frame[0];
                out[1] += frame[1];
            }
        }
    }
}

fn mapped_frame(frame: &mut Frame, source: &[Frame], play: &PadPlay) {
    let gain = play.velocity * play.fade;
    *frame = interpolate(source, play.position).map(|sample| sample * gain);
}

fn scale_channels(block: &mut [Frame], gain: Frame) {
    for frame in block {
        frame[0] *= gain[0];
        frame[1] *= gain[1];
    }
}

fn lookup(rig: *const NotaAudition) -> Option<Arc<Handle>> {
    HANDLES.lock().ok()?.get(&rig.addr()).cloned()
}

fn with_rig<T: Copy>(
    rig: *const NotaAudition,
    failure: T,
    op: impl FnOnce(&mut Rig, &AtomicBool) -> Option<T>,
) -> T {
    guarded(failure, || {
        let output = (|| {
            let handle = lookup(rig)?;
            let mut state = handle.rig.lock().ok()?;
            op(&mut state, &handle.cancelled)
        })();
        output.unwrap_or(failure)
    })
}

unsafe fn text<'a>(ptr: *const c_char) -> Option<&'a str> {
    if ptr.is_null() {
        return None;
    }
    unsafe { CStr::from_ptr(ptr) }.to_str().ok()
}

fn pad_mut(kit: &mut Kit, index: i32) -> Option<&mut Pad> {
    kit.pads.get_mut(usize::try_from(index).ok()?)
}

fn append_effect(effects: &mut Vec<AudioEffect>, kind: i32, rate: u32) -> Option<i32> {
    let index = i32::try_from(effects.len()).ok()?;
    effects.push(AudioEffect::new(kind, rate)?);
    Some(index)
}

fn set_effect(effects: &mut [AudioEffect], index: i32, name: &str, value: f32) -> Option<i32> {
    effects
        .get_mut(usize::try_from(index).ok()?)?
        .param(name, value)?;
    Some(1)
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_audition_create(sample_rate: f64) -> *mut NotaAudition {
    guarded(ptr::null_mut(), || {
        let sample_rate = if sample_rate <= 0.0 || sample_rate.is_nan() {
            48_000.0
        } else {
            sample_rate
        };
        // Keep generated notes and effect buffers within representable audio bounds.
        if !(1.0..=MAX_FRAMES as f64 / 3.0).contains(&sample_rate) {
            return ptr::null_mut();
        }
        let entry = Arc::new(Handle {
            cancelled: AtomicBool::new(false),
            rig: Mutex::new(Rig::new(sample_rate.round() as u32)),
        });
        let Ok(id) = NEXT_HANDLE.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |next| {
            next.checked_add(1)
        }) else {
            return ptr::null_mut();
        };
        let Ok(mut handles) = HANDLES.lock() else {
            return ptr::null_mut();
        };
        handles.insert(id, entry);
        ptr::without_provenance_mut(id)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_audition_destroy(rig: *mut NotaAudition) {
    guarded((), || {
        let entry = HANDLES
            .lock()
            .ok()
            .and_then(|mut handles| handles.remove(&rig.addr()));
        drop(entry);
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_audition_set_instrument(rig: *mut NotaAudition, kind: i32) -> i32 {
    with_rig(rig, 0, |rig, _| {
        rig.set_instrument(kind)?;
        Some(1)
    })
}

/// # Safety
/// A non-null `id` must point to a valid NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_audition_instrument_param(
    rig: *mut NotaAudition,
    id: *const c_char,
    value: f32,
) -> i32 {
    with_rig(rig, 0, |rig, _| {
        let mut settings = rig.instrument()?.clone();
        settings.set_parameter(unsafe { text(id)? }, value)?;
        rig.replace_instrument(settings)?;
        Some(1)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_audition_add_device(rig: *mut NotaAudition, kind: i32) -> i32 {
    with_rig(rig, -1, |rig, _| {
        append_effect(&mut rig.effects, kind, rig.rate)
    })
}

/// # Safety
/// A non-null `name` must point to a valid NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_audition_device_param(
    rig: *mut NotaAudition,
    index: i32,
    name: *const c_char,
    value: f32,
) -> i32 {
    with_rig(rig, 0, |rig, _| {
        set_effect(&mut rig.effects, index, unsafe { text(name)? }, value)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_audition_add_midi_effect(rig: *mut NotaAudition, kind: i32) -> i32 {
    with_rig(rig, -1, |rig, _| {
        let index = i32::try_from(rig.midi.len()).ok()?;
        rig.midi.push(MidiSettings::new(kind)?);
        Some(index)
    })
}

/// # Safety
/// A non-null `name` must point to a valid NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_audition_midi_param(
    rig: *mut NotaAudition,
    index: i32,
    name: *const c_char,
    value: f32,
) -> i32 {
    with_rig(rig, 0, |rig, _| {
        rig.midi
            .get_mut(usize::try_from(index).ok()?)?
            .param(unsafe { text(name)? }, value)?;
        Some(1)
    })
}

/// # Safety
/// A non-null `path` must point to a valid NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_audition_set_sampler_sample(
    rig: *mut NotaAudition,
    path: *const c_char,
    root_note: i32,
) -> i32 {
    with_rig(rig, 0, |rig, _| {
        rig.set_sampler(unsafe { text(path)? }, root_note)?;
        Some(1)
    })
}

/// # Safety
/// A non-null `program` must point to a valid NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_audition_set_mosaic_program(
    rig: *mut NotaAudition,
    program: *const c_char,
) -> i32 {
    with_rig(rig, 0, |rig, _| {
        rig.set_mosaic(unsafe { text(program)? })?;
        Some(1)
    })
}

/// # Safety
/// When `size` is positive, a non-null `data` must point to that many readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_audition_instrument_state(
    rig: *mut NotaAudition,
    data: *const u8,
    size: i32,
) -> i32 {
    with_rig(rig, 0, |rig, _| {
        let size = usize::try_from(size).ok()?;
        let bytes = if size == 0 {
            &[]
        } else if size > MAX_STATE || data.is_null() {
            return None;
        } else {
            unsafe { std::slice::from_raw_parts(data, size) }
        };
        rig.set_state(bytes)?;
        Some(1)
    })
}

/// # Safety
/// A non-null `path` must point to a valid NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_audition_set_source_file(
    rig: *mut NotaAudition,
    path: *const c_char,
    max_seconds: f64,
) -> i32 {
    with_rig(rig, 0, |rig, _| {
        if !max_seconds.is_finite() {
            return None;
        }
        rig.set_source_file(unsafe { text(path)? }, max_seconds)?;
        Some(1)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_audition_add_source_from(
    rig: *mut NotaAudition,
    part: *const NotaAudition,
    gain: f32,
) -> i32 {
    guarded(0, || {
        let Some(rendered) =
            lookup(part).and_then(|handle| handle.rig.lock().ok()?.rendered.clone())
        else {
            return 0;
        };
        with_rig(rig, 0, |rig, _| {
            rig.add_source(&rendered, gain)?;
            Some(1)
        })
    })
}

/// # Safety
/// A non-null `key` must point to a valid NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_audition_use_cached_source(
    rig: *mut NotaAudition,
    key: *const c_char,
) -> i32 {
    with_rig(rig, 0, |rig, _| {
        rig.use_cached_source(unsafe { text(key)? })?;
        Some(1)
    })
}

/// # Safety
/// A non-null `key` must point to a valid NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_audition_cache_source(
    rig: *mut NotaAudition,
    key: *const c_char,
    target_peak: f32,
) -> i32 {
    with_rig(rig, 0, |rig, _| {
        rig.cache_source(unsafe { text(key)? }, target_peak)?;
        Some(1)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_audition_use_kit(rig: *mut NotaAudition) -> i32 {
    with_rig(rig, 0, |rig, _| {
        rig.voice = Some(Voice::Kit(Kit { pads: Vec::new() }));
        Some(1)
    })
}

/// # Safety
/// A non-null `path` must point to a valid NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_audition_kit_add_pad(
    rig: *mut NotaAudition,
    note: i32,
    path: *const c_char,
    gain: f32,
    pan: f32,
    choke: i32,
) -> i32 {
    with_rig(rig, -1, |rig, _| {
        if !(0..=127).contains(&note) || !gain.is_finite() || !pan.is_finite() {
            return None;
        }
        let kit = rig.kit()?;
        let index = i32::try_from(kit.pads.len()).ok()?;
        let audio = read_audio(unsafe { text(path)? })?;
        let pan = pan.clamp(-1.0, 1.0);
        kit.pads.push(Pad {
            note: note as u8,
            audio,
            gain: [gain * (1.0 - pan).min(1.0), gain * (1.0 + pan).min(1.0)],
            choke,
            effects: Vec::new(),
            play: None,
            quiet: 48_000,
        });
        Some(index)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_audition_kit_pad_add_device(
    rig: *mut NotaAudition,
    pad: i32,
    kind: i32,
) -> i32 {
    with_rig(rig, -1, |rig, _| {
        let rate = rig.rate;
        append_effect(&mut pad_mut(rig.kit()?, pad)?.effects, kind, rate)
    })
}

/// # Safety
/// A non-null `name` must point to a valid NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_audition_kit_pad_device_param(
    rig: *mut NotaAudition,
    pad: i32,
    device: i32,
    name: *const c_char,
    value: f32,
) -> i32 {
    with_rig(rig, 0, |rig, _| {
        set_effect(
            &mut pad_mut(rig.kit()?, pad)?.effects,
            device,
            unsafe { text(name)? },
            value,
        )
    })
}

/// # Safety
/// When `count` is positive, non-null `notes` must point to that many initialized records.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_audition_render(
    rig: *mut NotaAudition,
    notes: *const NotaAuditionNote,
    count: i32,
    bpm: f64,
    phrase_beats: f64,
    max_tail_seconds: f64,
    flags: i32,
) -> i64 {
    with_rig(rig, -1, |rig, cancelled| {
        let count = usize::try_from(count).ok()?;
        let notes = if count == 0 {
            &[]
        } else if count > MAX_NOTES || notes.is_null() {
            return None;
        } else {
            unsafe { std::slice::from_raw_parts(notes, count) }
        };
        Some(rig.render(
            notes,
            bpm,
            phrase_beats,
            max_tail_seconds,
            flags & 1 != 0,
            cancelled,
        )? as i64)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_audition_cancel(rig: *mut NotaAudition) {
    guarded((), || {
        if let Some(handle) = lookup(rig) {
            handle.cancelled.store(true, Ordering::Relaxed);
        }
    });
}

/// # Safety
/// When `max_points` is positive, non-null `out` must have room for twice that many floats.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_audition_peaks(
    rig: *const NotaAudition,
    out: *mut f32,
    max_points: i32,
) -> i32 {
    with_rig(rig, 0, |rig, _| {
        let frames = &rig.rendered.as_ref()?.frames;
        let count = usize::try_from(max_points).ok()?.min(frames.len());
        if out.is_null() || count == 0 {
            return None;
        }
        let peaks = unsafe { std::slice::from_raw_parts_mut(out, count * 2) };
        for (index, bucket) in peaks.chunks_exact_mut(2).enumerate() {
            let start = (frames.len() as u64 * index as u64 / count as u64) as usize;
            let end = (frames.len() as u64 * (index + 1) as u64 / count as u64) as usize;
            let (mut min, mut max) = (0.0_f32, 0.0_f32);
            for sample in frames[start..end].iter().flatten() {
                min = min.min(*sample);
                max = max.max(*sample);
            }
            bucket.copy_from_slice(&[min, max]);
        }
        Some(count as i32)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_audition_seconds(rig: *const NotaAudition) -> f64 {
    with_rig(rig, 0.0, |rig, _| {
        Some(rig.rendered.as_ref()?.frames.len() as f64 / f64::from(rig.rate))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CString;
    use std::time::{Duration, Instant};

    struct Owned(*mut NotaAudition);

    impl Owned {
        fn new() -> Self {
            let handle = nota_audition_create(48_000.0);
            assert!(!handle.is_null());
            Self(handle)
        }
    }

    impl Drop for Owned {
        fn drop(&mut self) {
            nota_audition_destroy(self.0);
        }
    }

    fn fixture(path: &Path) -> CString {
        let mut frames = vec![[0.0; 2]; 4_800];
        frames[257][0] = 0.5;
        frames[513][1] = -0.25;
        Audio {
            sample_rate: 48_000,
            frames,
        }
        .write_wav(path)
        .unwrap();
        CString::new(path.canonicalize().unwrap().to_str().unwrap()).unwrap()
    }

    fn peaks(rig: *mut NotaAudition) -> (f32, f32) {
        let mut values = [0.0_f32; 128];
        assert_eq!(
            unsafe { nota_audition_peaks(rig, values.as_mut_ptr(), 64) },
            64
        );
        (
            values.iter().copied().fold(0.0, f32::min),
            values.into_iter().fold(0.0, f32::max),
        )
    }

    const NOTE: NotaAuditionNote = NotaAuditionNote {
        start_beat: 0.0,
        length_beats: 0.25,
        pitch: 60,
        velocity: 1.0,
    };

    fn note(rig: *mut NotaAudition) -> i64 {
        unsafe { nota_audition_render(rig, &NOTE, 1, 120.0, 0.5, 0.4, 0) }
    }

    #[test]
    fn file_source_and_cached_mix_match_pinned_impulse_peaks() {
        let root = tempfile::tempdir().unwrap();
        let file = fixture(&root.path().join("音の 素材.wav"));
        let source = Owned::new();
        let mixer = Owned::new();
        let cached = Owned::new();

        assert_eq!(
            unsafe { nota_audition_set_source_file(source.0, file.as_ptr(), 0.25) },
            1
        );
        assert_eq!(
            unsafe { nota_audition_render(source.0, ptr::null(), 0, 120.0, 0.0, 0.4, 0) },
            3168
        );
        assert_eq!(peaks(source.0), (-0.25, 0.5));
        assert_eq!(nota_audition_seconds(source.0), 3168.0 / 48_000.0);
        assert_eq!(nota_audition_add_source_from(mixer.0, source.0, 0.5), 1);
        let key = c"ndms-abi-file-source-and-cached-mix";
        assert_eq!(
            unsafe { nota_audition_cache_source(mixer.0, key.as_ptr(), 0.6) },
            1
        );
        assert_eq!(
            unsafe { nota_audition_use_cached_source(cached.0, key.as_ptr()) },
            1
        );
        assert_eq!(nota_audition_add_device(cached.0, 4), 0);
        assert_eq!(
            unsafe { nota_audition_device_param(cached.0, 0, c"Gain".as_ptr(), -3.0) },
            1
        );
        assert_eq!(
            unsafe { nota_audition_render(cached.0, ptr::null(), 0, 120.0, 0.0, 0.4, 0) },
            3168
        );
        let (min, max) = peaks(cached.0);
        assert!((min - (-0.212_383_73)).abs() < 1e-6);
        assert!((max - 0.424_767_46).abs() < 1e-6);
    }

    #[test]
    fn kit_passes_midi_and_audio_effects_through_the_same_render() {
        let root = tempfile::tempdir().unwrap();
        let file = fixture(&root.path().join("kit.wav"));
        let rig = Owned::new();
        assert_eq!(nota_audition_use_kit(rig.0), 1);
        assert_eq!(
            unsafe { nota_audition_kit_add_pad(rig.0, 60, file.as_ptr(), 0.5, -0.25, 1) },
            0
        );
        assert_eq!(nota_audition_kit_pad_add_device(rig.0, 0, 4), 0);
        assert_eq!(
            unsafe { nota_audition_kit_pad_device_param(rig.0, 0, 0, c"Gain".as_ptr(), -3.0) },
            1
        );
        assert_eq!(
            nota_audition_add_midi_effect(rig.0, MidiEffectKind::Velocity as i32),
            0
        );
        assert_eq!(
            unsafe { nota_audition_midi_param(rig.0, 0, c"Drive".as_ptr(), 1.0) },
            1
        );
        assert_eq!(note(rig.0), 3168);
        let (min, max) = peaks(rig.0);
        assert!((min - (-0.066_369_91)).abs() < 1e-6);
        assert!((max - 0.176_986_44).abs() < 1e-6);
    }

    #[test]
    fn a_cut_source_file_is_auditioned_up_to_the_cut() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("cut.wav");
        let name = fixture(&path);
        let bytes = std::fs::read(&path).unwrap();
        // Both impulses are before the cut.
        for length in [bytes.len(), 44 + 2_000 * 8 + 5] {
            std::fs::write(&path, &bytes[..length]).unwrap();
            let rig = Owned::new();
            unsafe {
                assert_eq!(nota_audition_set_source_file(rig.0, name.as_ptr(), 0.25), 1);
                nota_audition_render(rig.0, ptr::null(), 0, 120.0, 0.0, 0.4, 0);
            }
            assert_eq!(peaks(rig.0), (-0.25, 0.5));
        }
    }

    #[test]
    fn sampler_params_and_mosaic_program_render_loaded_assets() {
        let root = tempfile::tempdir().unwrap();
        let file = fixture(&root.path().join("日本語 と空白.wav"));
        let sampler = Owned::new();
        assert_eq!(nota_audition_set_instrument(sampler.0, SAMPLER), 1);
        assert_eq!(
            unsafe { nota_audition_set_sampler_sample(sampler.0, file.as_ptr(), 60) },
            1
        );
        assert_eq!(
            unsafe { nota_audition_instrument_param(sampler.0, c"volume".as_ptr(), 0.5) },
            1
        );
        assert_eq!(
            unsafe { nota_audition_instrument_state(sampler.0, ptr::null(), 0) },
            1
        );
        assert_eq!(note(sampler.0), 3168);
        let (min, max) = peaks(sampler.0);
        assert!((min - (-0.088_388_35)).abs() < 1e-6);
        assert!((max - 0.176_776_69).abs() < 1e-6);

        let program = CString::new(format!(
            "mosaic 1\nfile {}\ngroup\nzone f=0 root=60\n",
            file.to_str().unwrap().replace(' ', "%20")
        ))
        .unwrap();
        let mosaic = Owned::new();
        assert_eq!(nota_audition_set_instrument(mosaic.0, MOSAIC), 1);
        assert_eq!(
            unsafe { nota_audition_set_mosaic_program(mosaic.0, program.as_ptr()) },
            1
        );
        assert_eq!(note(mosaic.0), 3168);
        let (min, max) = peaks(mosaic.0);
        assert!((min - (-0.139_653_6)).abs() < 1e-6);
        assert!((max - 0.279_307_2).abs() < 1e-6);
    }

    #[test]
    fn editing_packed_instrument_parameters_keeps_other_state() {
        let rig = Owned::new();
        assert_eq!(nota_audition_set_instrument(rig.0, RHYTHM), 1);
        assert_eq!(
            unsafe { nota_audition_instrument_param(rig.0, c"volume".as_ptr(), 0.4) },
            1
        );
        let drum = NotaAuditionNote { pitch: 36, ..NOTE };
        assert!(unsafe { nota_audition_render(rig.0, &drum, 1, 120.0, 0.5, 0.4, 0) } > 0);
        assert!(peaks(rig.0).1 > 0.0);

        let twin = REGISTRATIONS.iter().find(|reg| reg.kind == TWIN).unwrap();
        let old_count = twin.parameters.len() - 36;
        let mut legacy = b"TWN1".to_vec();
        legacy.extend((old_count as u32).to_le_bytes());
        legacy.extend((0..old_count).flat_map(|_| 0.25_f32.to_le_bytes()));
        let upgraded = twin_state(twin, &legacy).unwrap();
        let reloaded = Instrument::prepare_with_state(
            &ProjectDocument::new(),
            &json!({"kind":TWIN}),
            Some(&upgraded),
            48_000,
        );
        assert!(reloaded.is_ok());
        assert_eq!(&upgraded[8..12], &0.25_f32.to_le_bytes());

        let aurora = Owned::new();
        assert_eq!(nota_audition_set_instrument(aurora.0, AURORA), 1);
        let mut state = 0.5_f32.to_le_bytes().to_vec();
        let mut tables = b"AWT1".to_vec();
        tables.extend(1_u32.to_le_bytes());
        tables.extend([0; 8]);
        state.extend(&tables);
        state.extend((tables.len() as u32).to_le_bytes());
        state.extend(b"AWT1");
        assert_eq!(
            unsafe { nota_audition_instrument_state(aurora.0, state.as_ptr(), state.len() as i32) },
            1
        );
        let reg = REGISTRATIONS.iter().find(|reg| reg.kind == AURORA).unwrap();
        let id = CString::new(reg.parameters[0].id).unwrap();
        assert_eq!(
            unsafe { nota_audition_instrument_param(aurora.0, id.as_ptr(), 0.6) },
            1
        );
        let handle = lookup(aurora.0).unwrap();
        let rig = handle.rig.lock().unwrap();
        let edited = rig.instrument().unwrap().state.as_deref().unwrap();
        assert_eq!(&edited[edited.len() - (state.len() - 4)..], &state[4..]);
    }

    #[test]
    fn cancellation_can_interrupt_a_render_holding_the_rig() {
        let rig = Owned::new();
        assert_eq!(nota_audition_set_instrument(rig.0, 0), 1);
        let handle = lookup(rig.0).unwrap();
        let address = rig.0.addr();
        let worker = std::thread::spawn(move || {
            let long = NotaAuditionNote {
                length_beats: 240.0,
                ..NOTE
            };
            unsafe {
                nota_audition_render(
                    ptr::without_provenance_mut(address),
                    &long,
                    1,
                    120.0,
                    240.0,
                    0.0,
                    0,
                )
            }
        });
        let deadline = Instant::now() + Duration::from_secs(2);
        while handle.rig.try_lock().is_ok() {
            assert!(Instant::now() < deadline, "render did not acquire the rig");
            std::thread::yield_now();
        }
        nota_audition_cancel(rig.0);
        assert_eq!(worker.join().unwrap(), -1);
        assert_eq!(nota_audition_seconds(rig.0), 0.0);
        assert_eq!(note(rig.0), -1);
    }

    #[test]
    fn null_stale_and_invalid_abi_arguments_do_not_touch_output() {
        let old = nota_audition_create(0.0);
        nota_audition_destroy(old);
        let rig = Owned::new();
        assert_ne!(old, rig.0);
        assert_eq!(nota_audition_set_instrument(old, SAMPLER), 0);
        assert_eq!(nota_audition_add_device(ptr::null_mut(), 4), -1);
        assert_eq!(
            unsafe { nota_audition_render(rig.0, ptr::null(), 1, 120.0, 1.0, 0.1, 0) },
            -1
        );
        let mut untouched = [3.0_f32; 2];
        assert_eq!(
            unsafe { nota_audition_peaks(rig.0, untouched.as_mut_ptr(), 1) },
            0
        );
        assert_eq!(untouched, [3.0, 3.0]);
    }
}
