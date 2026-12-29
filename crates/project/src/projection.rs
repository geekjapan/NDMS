// SPDX-License-Identifier: AGPL-3.0-only

use std::fmt::Arguments;
use std::fs::File;
use std::path::Path;

use ndms_media::{MediaError, WavReader};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::{ProjectDocument, ProjectError, transport_defaults};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Manifest<'a> {
    transport: Transport,
    #[serde(borrow)]
    tracks: Vec<Track<'a>>,
    #[serde(borrow, default)]
    master: Bus<'a>,
    #[serde(borrow)]
    mixer: Option<Mixer<'a>>,
    #[serde(borrow)]
    sections: Option<Vec<Section<'a>>>,
    #[serde(borrow)]
    scripting: Option<Scripting<'a>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Transport {
    bpm: f64,
    #[serde(rename = "loopOn")]
    _loop_on: Option<bool>,
    #[serde(rename = "metronomeOn")]
    _metronome_on: Option<bool>,
    #[serde(rename = "masterVolume")]
    _master_volume: f64,
    #[serde(rename = "timeSigNumerator")]
    _time_sig_numerator: i32,
    #[serde(rename = "timeSigDenominator")]
    _time_sig_denominator: i32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Mixer<'a> {
    pan_law: Option<&'a str>,
    #[serde(rename = "panLawLegacy")]
    _pan_law_legacy: Option<bool>,
}

#[derive(Deserialize)]
struct Section<'a> {
    #[serde(rename = "start")]
    _start: Option<f64>,
    #[serde(rename = "length")]
    _length: Option<f64>,
    #[serde(rename = "name")]
    _name: Option<&'a str>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Bus<'a> {
    #[serde(borrow)]
    devices: Vec<Device<'a>>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Track<'a> {
    #[serde(rename = "type")]
    kind: i32,
    #[serde(rename = "volume")]
    _volume: Option<f64>,
    #[serde(rename = "pan")]
    _pan: Option<f64>,
    #[serde(rename = "groupId")]
    _group_id: Option<i32>,
    #[serde(rename = "mainOutput")]
    _main_output: Option<i32>,
    monitor: Option<bool>,
    #[serde(rename = "sends")]
    _sends: Option<Vec<f64>>,
    #[serde(rename = "midiFrom")]
    _midi_from_index: Option<i32>,
    #[serde(borrow)]
    audio_clips: Vec<AudioClip<'a>>,
    #[serde(borrow)]
    takes: Option<Vec<SampleRef<'a>>>,
    #[serde(borrow)]
    session_slots: Vec<SessionSlot<'a>>,
    #[serde(borrow)]
    instrument: Option<Instrument<'a>>,
    #[serde(borrow)]
    midi_effects: Vec<Device<'a>>,
    #[serde(borrow)]
    devices: Vec<Device<'a>>,
    frozen_state: Option<&'a str>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AudioClip<'a> {
    sample: Option<&'a str>,
    #[serde(rename = "active")]
    _active: bool,
    #[serde(rename = "startBeat")]
    _start_beat: Option<f64>,
    #[serde(rename = "sourceOffsetFrames")]
    _source_offset_frames: Option<f64>,
    #[serde(rename = "lengthFrames")]
    _length_frames: Option<i64>,
    #[serde(rename = "gain")]
    _gain: Option<f64>,
    #[serde(rename = "adsr")]
    _adsr: Option<Adsr>,
    #[serde(rename = "takeId")]
    _take_id: Option<i32>,
    #[serde(rename = "joinedEdges")]
    _joined_edges: Option<i32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Adsr {
    #[serde(rename = "attackCurve")]
    _attack_curve: f64,
    #[serde(rename = "decayCurve")]
    _decay_curve: f64,
    #[serde(rename = "releaseCurve")]
    _release_curve: f64,
}

#[derive(Deserialize)]
struct SampleRef<'a> {
    sample: Option<&'a str>,
}

#[derive(Deserialize)]
struct SessionSlot<'a> {
    #[serde(borrow)]
    audio: Option<AudioClip<'a>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Instrument<'a> {
    kind: Option<i32>,
    plugin_id: Option<&'a str>,
    state: Option<&'a str>,
    preview: Option<&'a str>,
    #[serde(borrow)]
    sampler: Option<SampleRef<'a>>,
    #[serde(borrow)]
    voice_samples: Option<Vec<SampleRef<'a>>>,
    #[serde(borrow)]
    mosaic_samples: Option<Vec<SampleRef<'a>>>,
    #[serde(borrow)]
    rack_grain_samples: Option<Vec<SampleRef<'a>>>,
    #[serde(borrow)]
    wavetables: Option<Vec<SampleRef<'a>>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Device<'a> {
    kind: Option<i32>,
    builtin_kind: Option<i32>,
    plugin_id: Option<&'a str>,
    state: Option<&'a str>,
    preview: Option<&'a str>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Scripting<'a> {
    #[serde(borrow)]
    items: Vec<ScriptFile<'a>>,
    #[serde(borrow)]
    devices: Option<Vec<ScriptFile<'a>>>,
    #[serde(borrow)]
    samples: Option<Vec<ScriptFile<'a>>>,
}

#[derive(Deserialize)]
struct ScriptFile<'a> {
    name: Option<&'a str>,
    file: Option<&'a str>,
}

// Nota's ProjectService restores a missing slot as zero on nested Arp CC and automation paths.
fn default_rack_slot(rows: &mut [Value], chain: &str, slot: &str) {
    for row in rows.iter_mut().filter_map(Value::as_object_mut) {
        if row
            .get(chain)
            .and_then(Value::as_u64)
            .is_some_and(|index| i32::try_from(index).is_ok())
            && row.get(slot).is_none_or(Value::is_null)
        {
            row.insert(slot.into(), json!(0));
        }
    }
}

pub(crate) fn add_defaults(root: &mut Map<String, Value>) {
    let transport = root.entry("transport").or_insert_with(|| json!({}));
    if let Some(transport) = transport.as_object_mut() {
        for (key, default) in transport_defaults()
            .as_object()
            .expect("defaults are an object")
        {
            transport.entry(key).or_insert_with(|| default.clone());
        }
    }
    if let Some(master) = root.get_mut("master") {
        default_rack_slot(array_mut(master, "automation"), "chain", "slot");
    }
    let tracks = root.entry("tracks").or_insert_with(|| json!([]));
    if let Some(tracks) = tracks.as_array_mut() {
        for track in tracks {
            default_rack_slot(array_mut(track, "midiEffects"), "ccDestChain", "ccDestSlot");
            default_rack_slot(array_mut(track, "automation"), "chain", "slot");
            for clip in array_mut(track, "midiClips") {
                if let Some(clip) = clip.as_object_mut() {
                    clip.entry("active").or_insert(json!(true));
                }
            }
            for clip in array_mut(track, "audioClips") {
                clip_defaults(clip);
            }
            for slot in array_mut(track, "sessionSlots") {
                if let Some(clip) = slot.get_mut("audio") {
                    clip_defaults(clip);
                }
            }
        }
    }
}

fn array_mut<'a>(value: &'a mut Value, key: &str) -> &'a mut [Value] {
    value
        .get_mut(key)
        .and_then(Value::as_array_mut)
        .map_or(&mut [], Vec::as_mut_slice)
}

fn clip_defaults(clip: &mut Value) {
    if let Some(clip) = clip.as_object_mut() {
        clip.entry("active").or_insert(json!(true));
        if let Some(adsr) = clip.get_mut("adsr").and_then(Value::as_object_mut) {
            for key in ["attackCurve", "decayCurve", "releaseCurve"] {
                let current = adsr.entry(key).or_insert(json!(0.0));
                if current.is_null() {
                    *current = json!(0.0);
                }
            }
        }
    }
}

pub(crate) fn validate_sections(sections: &Value) -> Result<(), ProjectError> {
    Vec::<Section<'_>>::deserialize(sections)
        .map(|_| ())
        .map_err(|error| ProjectError::InvalidManifest(format!("sections: {error}")))
}

pub(crate) fn inspect(document: &ProjectDocument) -> Result<Vec<String>, ProjectError> {
    let value = document.manifest();
    let manifest = Manifest::deserialize(value)
        .map_err(|error| ProjectError::InvalidManifest(error.to_string()))?;
    if manifest.transport.bpm <= 0.0 {
        return Err(ProjectError::InvalidManifest(
            "transport.bpm must be positive".into(),
        ));
    }
    let _ = manifest.sections;
    let mut report = Report {
        document,
        warnings: Vec::new(),
    };
    if let Some(law) = manifest.mixer.and_then(|mixer| mixer.pan_law)
        && law != "balance"
        && law != "stereo"
    {
        report.unsupported(format_args!("mixer.panLaw"), law);
    }
    report.features(
        &value["master"],
        format_args!("master."),
        &["modulators", "cvLinks", "nestedSidechains"],
    );
    report.devices(
        format_args!("master.devices"),
        format_args!("Master"),
        &manifest.master.devices,
        &value["master"]["devices"],
        30,
    );
    for (index, track) in manifest.tracks.iter().enumerate() {
        report.track(track, &value["tracks"][index], index);
    }
    if let Some(scripting) = manifest.scripting {
        report.scripting(scripting);
    }
    Ok(report.warnings)
}

fn text(value: &Value) -> Option<&str> {
    value.as_str().filter(|text| !text.trim().is_empty())
}

struct Report<'a> {
    document: &'a ProjectDocument,
    warnings: Vec<String>,
}

impl Report<'_> {
    fn track(&mut self, track: &Track<'_>, value: &Value, index: usize) {
        let location = format!("tracks[{index}]");
        let label = match text(&value["name"]) {
            Some(name) => format!("Track {} {name:?}", index + 1),
            None => format!("Track {}", index + 1),
        };
        if !(0..=3).contains(&track.kind) {
            self.unsupported(
                format_args!("{location}.type"),
                &format!("track type {}", track.kind),
            );
        }
        if track.monitor == Some(true) {
            self.unsupported(format_args!("{location}.monitor"), "live input monitoring");
        }
        self.features(
            value,
            format_args!("{location}."),
            &[
                "modulators",
                "cvLinks",
                "nestedCcRoutes",
                "nestedSidechains",
            ],
        );
        self.devices(
            format_args!("{location}.devices"),
            format_args!("{label}"),
            &track.devices,
            &value["devices"],
            30,
        );
        self.devices(
            format_args!("{location}.midiEffects"),
            format_args!("{label}"),
            &track.midi_effects,
            &value["midiEffects"],
            7,
        );
        self.bundle_asset(format_args!("{location}.frozenState"), track.frozen_state);
        for (index, clip) in track.audio_clips.iter().enumerate() {
            self.clip(
                clip,
                &value["audioClips"][index],
                format_args!("{location}.audioClips[{index}]"),
            );
        }
        for (index, slot) in track.session_slots.iter().enumerate() {
            if let Some(clip) = &slot.audio {
                self.clip(
                    clip,
                    &value["sessionSlots"][index]["audio"],
                    format_args!("{location}.sessionSlots[{index}].audio"),
                );
            }
        }
        self.samples(
            format_args!("{location}.takes"),
            track.takes.as_deref(),
            true,
        );
        if let Some(instrument) = &track.instrument {
            let name = text(&value["instrument"]["pluginName"]);
            let location = format_args!("{location}.instrument");
            if let Some(id) = instrument.plugin_id.filter(|id| !id.is_empty()) {
                self.plugin(location, id);
            } else if instrument.kind == Some(-1) {
                let name = name.map_or_else(String::new, |name| format!(" {name:?}"));
                self.warnings.push(format!(
                    "{label}: plug-in instrument{name}: missing plug-in ID. Using the default synth for playback."
                ));
            } else if let Some(kind) = instrument.kind
                && !(0..=20).contains(&kind)
            {
                self.unsupported(location, &format!("instrument kind {kind}"));
            }
            self.bundle_asset(format_args!("{location}.state"), instrument.state);
            self.bundle_asset(format_args!("{location}.preview"), instrument.preview);
            if let Some(reference) = instrument.sampler.as_ref().and_then(|value| value.sample)
                && !reference.is_empty()
            {
                self.sample(format_args!("{location}.sampler.sample"), Some(reference));
            }
            self.samples(
                format_args!("{location}.voiceSamples"),
                instrument.voice_samples.as_deref(),
                instrument.kind != Some(12),
            );
            if instrument.kind == Some(12) {
                self.rhythm_samples(
                    format_args!("{location}.voiceSamples"),
                    instrument.voice_samples.as_deref().unwrap_or_default(),
                );
            }
            self.samples(
                format_args!("{location}.mosaicSamples"),
                instrument.mosaic_samples.as_deref(),
                true,
            );
            self.samples(
                format_args!("{location}.rackGrainSamples"),
                instrument.rack_grain_samples.as_deref(),
                true,
            );
            self.samples(
                format_args!("{location}.wavetables"),
                instrument.wavetables.as_deref(),
                false,
            );
        }
    }

    fn clip(&mut self, clip: &AudioClip<'_>, value: &Value, location: Arguments<'_>) {
        self.sample(format_args!("{location}.sample"), clip.sample);
        self.features(
            value,
            format_args!("{location}."),
            &["loop", "loopTiming", "retainedTiming"],
        );
    }

    fn samples(
        &mut self,
        location: Arguments<'_>,
        samples: Option<&[SampleRef<'_>]>,
        required: bool,
    ) {
        for (index, sample) in samples.unwrap_or_default().iter().enumerate() {
            if required || sample.sample.is_some_and(|reference| !reference.is_empty()) {
                self.sample(format_args!("{location}[{index}].sample"), sample.sample);
            }
        }
    }

    // A Rhythm pad with a damaged file falls back to its synth, so nothing else reports it.
    fn rhythm_samples(&mut self, location: Arguments<'_>, samples: &[SampleRef<'_>]) {
        for (index, sample) in samples.iter().enumerate() {
            let Some(reference) = sample.sample.filter(|reference| !reference.is_empty()) else {
                continue;
            };
            if self
                .document
                .resident_sample(Path::new(reference))
                .is_some()
            {
                continue;
            }
            let Ok(path) = self.document.resolve_sample(reference) else {
                continue;
            };
            let opened = File::open(path)
                .map_err(MediaError::from)
                .and_then(WavReader::open);
            if let Err(error) = opened.and_then(|wav| match wav.len() {
                0 => Err(MediaError::InvalidWav("empty audio")),
                _ => Ok(()),
            }) {
                self.warnings.push(format!(
                    "{location}[{index}].sample {reference:?}: couldn't reload this Rhythm voice sample: {error}"
                ));
            }
        }
    }

    fn plugin(&mut self, location: Arguments<'_>, id: &str) {
        self.warnings.push(format!(
            "{location}: plug-in {id:?} requires explicit authorization."
        ));
    }

    // These bounds describe the v39 file format. Device configuration and
    // runtime support are validated by the renderer, before audio starts.
    fn devices(
        &mut self,
        location: Arguments<'_>,
        owner: Arguments<'_>,
        devices: &[Device<'_>],
        values: &Value,
        max_kind: i32,
    ) {
        for (index, device) in devices.iter().enumerate() {
            let location = format_args!("{location}[{index}]");
            if let Some(id) = device.plugin_id.filter(|id| !id.is_empty()) {
                self.plugin(location, id);
            } else if device.builtin_kind == Some(-1) {
                let name = text(&values[index]["pluginName"])
                    .map_or_else(|| (index + 1).to_string(), |name| format!("{name:?}"));
                self.warnings.push(format!(
                    "{owner}: plug-in effect {name}: missing plug-in ID. Skipping this effect during playback."
                ));
            } else if let Some(kind) = device.builtin_kind.or(device.kind)
                && !(0..=max_kind).contains(&kind)
            {
                self.unsupported(location, &format!("device kind {kind}"));
            }
            self.bundle_asset(format_args!("{location}.state"), device.state);
            self.bundle_asset(format_args!("{location}.preview"), device.preview);
        }
    }

    fn scripting(&mut self, scripting: Scripting<'_>) {
        for (field, entries) in [
            ("items", scripting.items),
            ("devices", scripting.devices.unwrap_or_default()),
            ("samples", scripting.samples.unwrap_or_default()),
        ] {
            for (index, script) in entries.iter().enumerate() {
                let location = format!("scripting.{field}[{index}]");
                let label = script.name.or(script.file).unwrap_or("unnamed");
                if field != "samples" {
                    self.warnings
                        .push(format!("{location}: unapproved script {label:?}."));
                }
                match script.file.filter(|file| !file.is_empty()) {
                    Some(file) => self.bundle_asset(format_args!("{location}.file"), Some(file)),
                    None => self
                        .warnings
                        .push(format!("{location}.file: missing bundle reference.")),
                }
            }
        }
    }

    fn features(&mut self, value: &Value, prefix: Arguments<'_>, keys: &[&str]) {
        for key in keys {
            if value.get(key).is_some_and(|value| {
                !value.is_null() && !value.as_array().is_some_and(Vec::is_empty)
            }) {
                self.unsupported(format_args!("{prefix}{key}"), key);
            }
        }
    }

    fn unsupported(&mut self, location: Arguments<'_>, description: &str) {
        self.warnings
            .push(format!("{location}: unsupported feature {description:?}."));
    }

    fn sample(&mut self, location: Arguments<'_>, reference: Option<&str>) {
        let Some(reference) = reference.filter(|reference| !reference.is_empty()) else {
            self.warnings
                .push(format!("{location}: missing sample reference."));
            return;
        };
        if let Err(error) = self.document.resolve_sample(reference) {
            self.warnings
                .push(format!("{location} {reference:?}: {error}"));
        }
    }

    fn bundle_asset(&mut self, location: Arguments<'_>, reference: Option<&str>) {
        if let Some(reference) = reference.filter(|reference| !reference.is_empty())
            && let Err(error) = self.document.validate_bundle_file(reference)
        {
            self.warnings
                .push(format!("{location} {reference:?}: {error}"));
        }
    }
}
