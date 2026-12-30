// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.
// Adapted from MultisampleMapper.cs and AudioPitch.cs at ea4778c2.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

use ndms_instruments::MOSAIC_SAMPLE_PREFIX;
use ndms_media::Audio;
use ndms_project::PreparedAudio;
use serde_json::{Value, json};

use super::MultisampleSource;
use crate::mosaic_escape;
use crate::tools::kit_tools::midi_note;

const DYNAMICS: [&str; 10] = [
    "pppp", "ppp", "pp", "p", "mp", "mf", "f", "ff", "fff", "ffff",
];
const INTENSITY: [&str; 6] = ["soft", "med", "medium", "mid", "hard", "loud"];
const RANDOM_NO_REPEAT: u8 = 2;

pub(crate) struct Proposal<'a> {
    pub instruments: Vec<Instrument<'a>>,
    pub octave_shift: i16,
    pub octave_verdict: String,
    pub(super) octave_check: OctaveCheck,
}

/// What the pitch detector was asked about the octave numbers of the names.
#[derive(Default)]
pub(super) struct OctaveCheck {
    /// The notes that the names of the probed files spell.
    pub named: Vec<i16>,
    /// Probed files in which a pitch was heard.
    pub heard: usize,
}

pub(crate) struct Instrument<'a> {
    pub name: String,
    pub(super) files: Vec<Region<'a>>,
    pub(super) layers: Vec<String>,
    pub(super) gaps: BTreeSet<i16>,
}

pub(super) struct Region<'a> {
    pub source: usize,
    pub name: &'a str,
    pub note: Option<i16>,
    /// The note as the name spells it, before the octave shift.
    pub named: Option<i16>,
    pub method: &'static str,
    pub layer: String,
    /// The name has no layer, and the file joined the softest one.
    pub layer_guessed: bool,
    pub rr: u8,
    pub release: bool,
    pub confidence: u8,
    pub duplicate: bool,
    pub keys: [i16; 2],
    pub velocity: [u8; 2],
    /// It covers a key more than two semitones away.
    pub stretched: bool,
    /// The next root of its set is more than five semitones away.
    pub near_gap: bool,
}

impl Region<'_> {
    pub fn used(&self) -> bool {
        self.note.is_some() && !self.duplicate
    }
}

fn number_token(token: &str, prefixes: &[&str], digits: usize) -> Option<u16> {
    let value = prefixes
        .iter()
        .filter_map(|prefix| token.strip_prefix(prefix))
        .find(|value| {
            !value.is_empty()
                && value.len() <= digits
                && value.bytes().all(|byte| byte.is_ascii_digit())
        })?;
    value.parse().ok()
}

fn note_token(token: &str) -> Option<i16> {
    if !token.starts_with(|ch: char| ('a'..='g').contains(&ch)) || token.chars().count() > 4 {
        return None;
    }
    midi_note(&token.replace('s', "#")).ok().map(i16::from)
}

fn parse_name(source: usize, name: &str) -> (String, Region<'_>) {
    let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
    let tokens: Vec<_> = stem
        .to_lowercase()
        .split(|ch: char| {
            ch.is_whitespace() || matches!(ch, '_' | '-' | '.' | '(' | ')' | '[' | ']')
        })
        .filter(|token| !token.is_empty())
        .map(str::to_owned)
        .collect();
    let pitch = tokens
        .iter()
        .enumerate()
        .rev()
        .find_map(|(i, token)| note_token(token).map(|n| (i, n)));
    let mut region = Region {
        source,
        name,
        note: pitch.map(|(_, note)| note),
        named: None,
        method: if pitch.is_some() { "name" } else { "" },
        layer: String::new(),
        layer_guessed: false,
        rr: 0,
        release: false,
        confidence: if pitch.is_some() { 98 } else { 0 },
        duplicate: false,
        keys: [0, 127],
        velocity: [0, 127],
        stretched: false,
        near_gap: false,
    };
    let mut stem = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        if pitch.is_some_and(|(position, _)| position == index) {
            continue;
        }
        if let Some(step) = number_token(token, &["rr", "seq", "robin"], 2) {
            region.rr = step.min(64) as u8;
        } else if matches!(token.as_str(), "rel" | "release" | "rls" | "relse") {
            region.release = true;
        } else if (index > 0 && DYNAMICS.contains(&token.as_str()))
            || INTENSITY.contains(&token.as_str())
        {
            region.layer.clone_from(token);
        } else if let Some(layer) =
            number_token(token, &["v", "vel", "vl", "velocity", "layer", "dyn"], 3)
        {
            region.layer = format!("v{layer}");
        } else if !matches!(
            token.as_str(),
            "take"
                | "copy"
                | "final"
                | "edit"
                | "new"
                | "old"
                | "mono"
                | "stereo"
                | "st"
                | "norm"
                | "normalized"
                | "trimmed"
                | "sample"
                | "samp"
                | "smp"
        ) && number_token(token, &["take", "t"], 2).is_none()
        {
            stem.push(token.as_str());
        }
    }
    if region.note.is_none()
        && let Some((index, note)) = stem.iter().enumerate().rev().find_map(|(i, token)| {
            let token = token.strip_prefix('n').unwrap_or(token);
            (2..=3)
                .contains(&token.len())
                .then(|| token.parse::<i16>().ok())
                .flatten()
                .filter(|note| (12..=120).contains(note))
                .map(|note| (i, note))
        })
    {
        region.note = Some(note);
        region.method = "midi";
        region.confidence = 95;
        stem.remove(index);
    }
    region.named = region.note;
    let name = if stem.is_empty() {
        if region.method == "name" && region.layer.is_empty() && region.rr == 0 && !region.release {
            region.confidence = 90;
        }
        "sample".into()
    } else {
        stem.join("_")
    };
    (name, region)
}

pub(crate) fn map(sources: &[MultisampleSource], octave: Option<i16>, edge: i16) -> Proposal<'_> {
    map_estimates(
        sources.iter().map(|source| source.name.as_str()),
        |index| detect_pitch(&sources[index].audio),
        octave,
        edge,
    )
}

fn octave_probes<'a, 'b>(parsed: &'a [(String, Region<'b>)]) -> Vec<&'a Region<'b>> {
    let mut named: Vec<_> = parsed
        .iter()
        .map(|(_, region)| region)
        .filter(|region| region.method == "name" && !region.release)
        .collect();
    named.sort_by_key(|region| region.note);
    let len = named.len();
    if len > 3 {
        vec![named[len / 6], named[len / 2], named[len * 5 / 6]]
    } else {
        named
    }
}

/// The files whose pitch the mapping needs: the octave probes, then those without a note.
pub(super) fn pitch_wanted<'a>(names: impl Iterator<Item = &'a str>) -> Vec<usize> {
    let parsed: Vec<_> = names
        .enumerate()
        .map(|(index, name)| parse_name(index, name))
        .collect();
    let unnamed = parsed
        .iter()
        .map(|(_, region)| region)
        .filter(|region| region.note.is_none());
    octave_probes(&parsed)
        .into_iter()
        .chain(unnamed)
        .map(|region| region.source)
        .collect()
}

pub(super) fn pitch_estimates(
    sources: &[MultisampleSource],
    cancelled: impl Fn() -> bool,
) -> Result<Vec<Option<f64>>, &'static str> {
    let mut estimates = vec![None; sources.len()];
    for source in pitch_wanted(sources.iter().map(|source| source.name.as_str())) {
        if cancelled() {
            return Err("The sample selection is no longer active");
        }
        estimates[source] = detect_pitch(&sources[source].audio);
    }
    Ok(estimates)
}

pub(super) fn map_estimates<'a>(
    names: impl Iterator<Item = &'a str>,
    pitch: impl Fn(usize) -> Option<f64>,
    octave: Option<i16>,
    edge: i16,
) -> Proposal<'a> {
    let mut parsed: Vec<_> = names
        .enumerate()
        .map(|(index, name)| parse_name(index, name))
        .collect();
    let mut octave_check = OctaveCheck::default();
    let (octave_shift, octave_verdict) = if let Some(shift) = octave {
        (
            shift,
            if shift == 12 {
                "C3 = MIDI 60 (forced)"
            } else {
                "C4 = MIDI 60 (forced)"
            }
            .into(),
        )
    } else {
        let probes = octave_probes(&parsed);
        let offsets: Vec<_> = probes
            .iter()
            .filter_map(|region| {
                let heard = pitch(region.source)?;
                let named = f64::from(region.note?);
                Some(((heard - named) / 12.).round_ties_even() as i16 * 12)
            })
            .collect();
        octave_check = OctaveCheck {
            named: probes.iter().filter_map(|region| region.note).collect(),
            heard: offsets.len(),
        };
        if let Some(&shift) = offsets
            .first()
            .filter(|shift| shift.abs() == 12 && offsets.iter().all(|value| value == *shift))
        {
            (
                shift,
                format!(
                    "Pitch detector on {} samples found a stable {shift:+} semitone offset.",
                    offsets.len()
                ),
            )
        } else {
            (0, "No consistent octave shift detected.".into())
        }
    };
    let mut grouped = BTreeMap::<String, Vec<Region<'_>>>::new();
    for (name, mut region) in parsed.drain(..) {
        if let Some(note) = &mut region.note {
            // A MIDI number moves with the set too (MultisampleMapper.cs:226).
            *note = (*note + octave_shift).clamp(0, 127);
        } else if let Some(heard) = pitch(region.source) {
            let note = heard.round_ties_even();
            region.note = Some((note as i16).clamp(0, 127));
            region.confidence = (70.0 - (heard - note).abs() * 50.0).clamp(40., 70.) as u8;
            region.method = "analysis";
        }
        grouped.entry(name).or_default().push(region);
    }
    // A single file whose stem extends a real instrument's stem is a take of it. The longest
    // such stem wins.
    let stragglers: Vec<_> = grouped
        .iter()
        .filter(|(_, files)| files.len() == 1)
        .filter_map(|(small, _)| {
            let (large, _) = small
                .rmatch_indices('_')
                .filter_map(|(end, _)| grouped.get_key_value(&small[..end]))
                .find(|(_, files)| files.len() > 1)?;
            Some((small.clone(), large.clone()))
        })
        .collect();
    for (small, large) in stragglers {
        let mut files = grouped.remove(&small).expect("existing instrument");
        grouped
            .get_mut(&large)
            .expect("existing instrument")
            .append(&mut files);
    }
    let mut instruments = grouped
        .into_iter()
        .map(|(name, files)| Instrument::layout(name, files, edge))
        .collect::<Vec<_>>();
    instruments.sort_by_key(|instrument| std::cmp::Reverse(instrument.used().count()));
    Proposal {
        instruments,
        octave_shift,
        octave_verdict,
        octave_check,
    }
}

impl<'a> Instrument<'a> {
    fn layout(name: String, mut files: Vec<Region<'a>>, edge: i16) -> Self {
        let layer_order = |layer: &str| {
            DYNAMICS
                .iter()
                .position(|item| *item == layer)
                .map(|index| 100 + index)
                .or_else(|| {
                    INTENSITY
                        .iter()
                        .position(|item| *item == layer)
                        .map(|index| 200 + index)
                })
                .or_else(|| {
                    layer
                        .strip_prefix('v')?
                        .parse::<usize>()
                        .ok()
                        .map(|index| 300 + index)
                })
                .unwrap_or(0)
        };
        files.sort_by_key(|region| {
            (
                region.name.to_ascii_lowercase().contains("copy"),
                region.name,
            )
        });
        let mut seen = BTreeSet::new();
        for region in &mut files {
            if let Some(note) = region.note {
                region.duplicate =
                    !seen.insert((note, region.layer.clone(), region.rr, region.release));
            }
        }
        // A file without a layer among layered ones joins the softest layer. It is no duplicate
        // of a file there (MultisampleMapper.cs:285-295).
        let softest = files
            .iter()
            .filter(|region| region.used() && !region.release && !region.layer.is_empty())
            .min_by_key(|region| layer_order(&region.layer))
            .map(|region| region.layer.clone());
        if let Some(softest) = softest {
            for region in &mut files {
                if region.used() && !region.release && region.layer.is_empty() {
                    region.layer.clone_from(&softest);
                    region.layer_guessed = true;
                }
            }
        }
        let mut layers: Vec<_> = files
            .iter()
            .filter(|region| region.used() && !region.release)
            .map(|region| region.layer.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        layers.sort_by_key(|layer| layer_order(layer));
        let mut sets = BTreeMap::<_, Vec<usize>>::new();
        for (index, region) in files
            .iter_mut()
            .enumerate()
            .filter(|(_, region)| region.used())
        {
            if let Some(position) = layers
                .iter()
                .position(|layer| !region.release && *layer == region.layer)
            {
                let split = |boundary| {
                    (126.0 * boundary as f64 / layers.len() as f64).round_ties_even() as u8
                };
                let lo = if position == 0 {
                    0
                } else {
                    split(position) + 1
                };
                let hi = if position + 1 == layers.len() {
                    127
                } else {
                    split(position + 1)
                };
                region.velocity = [lo, hi];
            }
            let layer = if region.release {
                String::new()
            } else {
                region.layer.clone()
            };
            sets.entry((region.release, layer, region.rr))
                .or_default()
                .push(index);
        }
        let mut gaps = BTreeSet::new();
        for ((release, _, _), indexes) in sets {
            let roots = indexes
                .iter()
                .filter_map(|index| files[*index].note)
                .collect::<BTreeSet<_>>();
            let ordered = roots.into_iter().collect::<Vec<_>>();
            for index in indexes {
                let root = files[index].note.expect("mapped note");
                let far = |other: Option<&i16>| other.is_some_and(|key| root.abs_diff(*key) > 5);
                let position = ordered.binary_search(&root).expect("note in key set");
                let lo = if position == 0 {
                    (root - edge).max(0)
                } else {
                    (ordered[position - 1] + root) / 2 + 1
                };
                let hi = ordered
                    .get(position + 1)
                    .map_or((root + edge).min(127), |next| (root + next) / 2);
                let below = position.checked_sub(1).and_then(|index| ordered.get(index));
                files[index].keys = [lo, hi];
                files[index].stretched = root - lo > 2 || hi - root > 2;
                if !release {
                    files[index].near_gap = far(below) || far(ordered.get(position + 1));
                    if far(below) {
                        gaps.insert(lo - 1);
                    }
                }
            }
        }
        Self {
            name,
            files,
            layers,
            gaps,
        }
    }

    pub(super) fn used(&self) -> impl Iterator<Item = &Region<'a>> + Clone {
        self.files.iter().filter(|region| region.used())
    }

    pub(super) fn confidence(&self) -> u8 {
        let count = self.used().count().max(1);
        let sum: u32 = self.used().map(|region| u32::from(region.confidence)).sum();
        (f64::from(sum) / count as f64).round_ties_even() as u8
    }

    pub(super) fn has_samples(&self) -> bool {
        self.used().next().is_some()
    }

    pub(super) fn report(&self) -> Value {
        json!({
            "name": self.name, "files": self.files.len(),
            "roots": self.used().filter(|region| !region.release).filter_map(|region| region.note).collect::<BTreeSet<_>>().len(),
            "layers": self.layers,
            "roundRobin": self.used().map(|region| region.rr).max().unwrap_or(0),
            "releaseSamples": self.used().filter(|region| region.release).count(),
            "confidence": self.confidence(),
            "gaps": self.gaps.iter().map(|note| note_name(*note)).collect::<Vec<_>>(),
            "rows": self.files.iter().map(|region| json!({
                "file": region.name, "note": region.note.map_or("—".into(), note_name),
                "from": region.method, "layer": region.layer, "rr": region.rr,
                "release": region.release, "confidence": region.confidence, "duplicate": region.duplicate,
            })).collect::<Vec<_>>()
        })
    }

    pub(super) fn build(
        &self,
        collection: &[MultisampleSource],
        cancelled: impl Fn() -> bool,
    ) -> Result<(String, Vec<PreparedAudio>), &'static str> {
        const MAX_PCM_FRAMES: usize = 32 * 1024 * 1024;
        if self.used().count() == 0 {
            return Err("The selected instrument has no mapped samples");
        }
        if self.used().fold(0usize, |frames, region| {
            frames.saturating_add(collection[region.source].audio.frames.len())
        }) > MAX_PCM_FRAMES
        {
            return Err("The selected instrument exceeds the Mosaic PCM frame limit");
        }
        let (program, sources) = self.program("published-samples");
        let names: Vec<_> = sources
            .iter()
            .map(|&source| collection[source].name.as_str())
            .collect();
        let program = ndms_instruments::mosaic_program_with_named_roots(&program, &names);
        let assets = sources
            .into_iter()
            .map(|source| {
                let source = &collection[source];
                if cancelled() {
                    return Err("The request is no longer active");
                }
                PreparedAudio::stage(source.audio.clone(), source.channels)
                    .map_err(|_| "Could not prepare the selected sample")
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok((program, assets))
    }

    pub(crate) fn pack_program(
        &self,
        collection: &[MultisampleSource],
    ) -> Option<(String, Vec<String>)> {
        let mut roots = self
            .used()
            .filter(|region| !region.release)
            .filter_map(|region| region.note);
        let first = roots.next()?;
        if !roots.any(|note| note != first) {
            return None;
        }
        let (program, sources) = self.program("sample-pack");
        Some((
            program,
            sources
                .into_iter()
                .map(|source| collection[source].reference.clone())
                .collect(),
        ))
    }

    pub(super) fn program(&self, collection: &str) -> (String, Vec<usize>) {
        self.program_with(&format!("source folder {collection}\n"), RANDOM_NO_REPEAT)
    }

    /// A group for each velocity layer and one for the release samples. The result names the
    /// files by their place in the returned list.
    pub(super) fn program_with(&self, header: &str, round_robin: u8) -> (String, Vec<usize>) {
        let mut program = format!("mosaic 1\n{header}");
        let mut sources = Vec::new();
        for (group, layer) in self
            .layers
            .iter()
            .map(Some)
            .chain(self.used().any(|region| region.release).then_some(None))
            .enumerate()
        {
            let mut regions: Vec<_> = self
                .used()
                .filter(|region| {
                    layer.map_or(region.release, |layer| {
                        !region.release && &region.layer == layer
                    })
                })
                .collect();
            regions.sort_by_key(|region| (region.note, region.rr));
            let steps = regions
                .iter()
                .map(|region| region.rr)
                .max()
                .unwrap_or(1)
                .max(1);
            let name = match layer {
                None => "Release".to_owned(),
                Some(layer) if self.layers.len() > 1 => {
                    let layer = if layer.is_empty() { "—" } else { layer };
                    mosaic_escape(&format!("Sustain · {layer}"))
                }
                Some(_) => "Sustain".to_owned(),
            };
            writeln!(program, "group rr={round_robin} seq={steps} name={name}").unwrap();
            for region in regions {
                let file = sources.len();
                sources.push(region.source);
                writeln!(program, "file {MOSAIC_SAMPLE_PREFIX}{file}").unwrap();
                writeln!(
                    program,
                    "zone f={file} g={group} root={} klo={} khi={} vlo={} vhi={} seq={} trig={}",
                    region.note.expect("mapped region"),
                    region.keys[0],
                    region.keys[1],
                    region.velocity[0],
                    region.velocity[1],
                    region.rr.max(1),
                    u8::from(region.release)
                )
                .unwrap();
            }
        }
        (program, sources)
    }
}

pub(crate) fn note_name(note: i16) -> String {
    const NAMES: [&str; 12] = [
        "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
    ];
    format!("{}{}", NAMES[note as usize % 12], note / 12 - 1)
}

pub(super) fn detect_pitch(audio: &Audio) -> Option<f64> {
    if !(8000..=192_000).contains(&audio.sample_rate) || audio.frames.len() < 8192 {
        return None;
    }
    let rate = audio.sample_rate as usize;
    let len = audio.frames.len().min(rate * 3 / 2);
    let win = 2048;
    let max_lag = rate / 30;
    let min_lag = (rate / 2000).max(2);
    let start = (len / 4)
        .max(rate / 20)
        .min(len.checked_sub(win + max_lag)?);
    let mut normalized = vec![1.0; max_lag];
    let mut running = 0.0;
    let mono = |frame: [f32; 2]| (f64::from(frame[0]) + f64::from(frame[1])) * 0.5;
    for (lag, output) in normalized.iter_mut().enumerate().skip(1) {
        let sum: f64 = audio.frames[start..start + win]
            .iter()
            .zip(&audio.frames[start + lag..start + win + lag])
            .map(|(a, b)| (mono(*a) - mono(*b)).powi(2))
            .sum();
        running += sum;
        if running > 1e-12 {
            *output = sum * lag as f64 / running;
        }
    }
    let mut best = if let Some(first) = (min_lag..max_lag - 1).find(|lag| normalized[*lag] < 0.15) {
        let mut best = first;
        while best + 1 < max_lag && normalized[best + 1] < normalized[best] {
            best += 1;
        }
        best
    } else {
        (min_lag..max_lag)
            .min_by(|a, b| normalized[*a].total_cmp(&normalized[*b]))
            .filter(|lag| normalized[*lag] <= 0.6)?
    } as f64;
    let index = best as usize;
    if index + 1 < max_lag {
        let [previous, middle, next] = [
            normalized[index - 1],
            normalized[index],
            normalized[index + 1],
        ];
        let denominator = 2.0 * (2.0 * middle - next - previous);
        if denominator.abs() > 1e-12 {
            best += (next - previous) / denominator;
        }
    }
    Some(69.0 + 12.0 * (rate as f64 / (best * 440.0)).log2())
}
