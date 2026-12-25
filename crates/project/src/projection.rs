// SPDX-License-Identifier: AGPL-3.0-only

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
    loop_on: Option<bool>,
    metronome_on: Option<bool>,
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
    group_id: Option<i32>,
    main_output: Option<i32>,
    monitor: Option<bool>,
    sends: Option<Vec<f64>>,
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
    take_id: Option<i32>,
    joined_edges: Option<i32>,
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
    let tracks = root.entry("tracks").or_insert_with(|| json!([]));
    if let Some(tracks) = tracks.as_array_mut() {
        for track in tracks {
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
        report.unsupported("mixer.panLaw", law);
    }
    report.features(value, "", &["masterVolumeAutomation"]);
    report.features(
        &value["master"],
        "master.",
        &["modulators", "cvLinks", "nestedSidechains"],
    );
    for (field, enabled) in [
        ("loopOn", manifest.transport.loop_on),
        ("metronomeOn", manifest.transport.metronome_on),
    ] {
        if enabled == Some(true) {
            report.unsupported(&format!("transport.{field}"), field);
        }
    }
    if let Some(lanes) = value["master"]["automation"].as_array() {
        for (index, lane) in lanes.iter().enumerate() {
            if lane["target"].as_i64() != Some(6)
                && lane["points"]
                    .as_array()
                    .is_some_and(|points| !points.is_empty())
            {
                report.unsupported(&format!("master.automation[{index}]"), "master automation");
            }
        }
    }
    report.devices("master.devices", &manifest.master.devices);
    for (index, track) in manifest.tracks.iter().enumerate() {
        report.track(track, &value["tracks"][index], &format!("tracks[{index}]"));
    }
    if let Some(scripting) = manifest.scripting {
        report.scripting(scripting);
    }
    Ok(report.warnings)
}

struct Report<'a> {
    document: &'a ProjectDocument,
    warnings: Vec<String>,
}

impl Report<'_> {
    fn track(&mut self, track: &Track<'_>, value: &Value, location: &str) {
        if track.kind != 0 {
            self.unsupported(
                &format!("{location}.type"),
                &format!("track type {}", track.kind),
            );
        }
        for (field, enabled, description) in [
            (
                "groupId",
                track.group_id.is_some_and(|index| index != -1),
                "group routing",
            ),
            (
                "mainOutput",
                track.main_output.is_some_and(|index| index != -2),
                "custom main routing",
            ),
            (
                "monitor",
                track.monitor == Some(true),
                "live input monitoring",
            ),
            (
                "sends",
                track
                    .sends
                    .as_ref()
                    .is_some_and(|sends| sends.iter().any(|gain| *gain != 0.0)),
                "send routing",
            ),
        ] {
            if enabled {
                self.unsupported(&format!("{location}.{field}"), description);
            }
        }
        self.features(
            value,
            &format!("{location}."),
            &[
                "midiClips",
                "automation",
                "modulators",
                "cvLinks",
                "takes",
                "sessionSlots",
            ],
        );
        self.devices(&format!("{location}.devices"), &track.devices);
        self.devices(&format!("{location}.midiEffects"), &track.midi_effects);
        self.bundle_asset(&format!("{location}.frozenState"), track.frozen_state);
        if track.frozen_state.is_some_and(|path| !path.is_empty()) {
            self.unsupported(&format!("{location}.frozenState"), "frozen audio");
        }
        for (index, clip) in track.audio_clips.iter().enumerate() {
            self.clip(
                clip,
                &value["audioClips"][index],
                &format!("{location}.audioClips[{index}]"),
            );
        }
        for (index, slot) in track.session_slots.iter().enumerate() {
            if let Some(clip) = &slot.audio {
                self.clip(
                    clip,
                    &value["sessionSlots"][index]["audio"],
                    &format!("{location}.sessionSlots[{index}].audio"),
                );
            }
        }
        self.samples(&format!("{location}.takes"), track.takes.as_deref(), true);
        if let Some(instrument) = &track.instrument {
            let location = format!("{location}.instrument");
            let description = instrument.plugin_id.map_or_else(
                || format!("instrument kind {}", instrument.kind.unwrap_or(0)),
                str::to_owned,
            );
            self.unsupported(&location, &description);
            self.bundle_asset(&format!("{location}.state"), instrument.state);
            self.bundle_asset(&format!("{location}.preview"), instrument.preview);
            if let Some(reference) = instrument.sampler.as_ref().and_then(|value| value.sample)
                && !reference.is_empty()
            {
                self.sample(&format!("{location}.sampler.sample"), Some(reference));
            }
            self.samples(
                &format!("{location}.voiceSamples"),
                instrument.voice_samples.as_deref(),
                true,
            );
            self.samples(
                &format!("{location}.wavetables"),
                instrument.wavetables.as_deref(),
                false,
            );
        }
    }

    fn clip(&mut self, clip: &AudioClip<'_>, value: &Value, location: &str) {
        self.sample(&format!("{location}.sample"), clip.sample);
        self.features(
            value,
            &format!("{location}."),
            &[
                "loop",
                "loopTiming",
                "volumeEnvelope",
                "panEnvelope",
                "adsr",
                "retainedTiming",
            ],
        );
        for parameter in ["pitchSemitones", "warpEnabled"] {
            if value[parameter]
                .as_f64()
                .is_some_and(|number| number != 0.0)
            {
                self.unsupported(&format!("{location}.{parameter}"), parameter);
            }
        }
        if value["reversed"].as_bool() == Some(true) {
            self.unsupported(&format!("{location}.reversed"), "reversed audio");
        }
        if clip.take_id.is_some() || clip.joined_edges.is_some_and(|edges| edges != 0) {
            self.unsupported(location, "take joins");
        }
    }

    fn samples(&mut self, location: &str, samples: Option<&[SampleRef<'_>]>, required: bool) {
        for (index, sample) in samples.unwrap_or_default().iter().enumerate() {
            if required || sample.sample.is_some_and(|reference| !reference.is_empty()) {
                self.sample(&format!("{location}[{index}].sample"), sample.sample);
            }
        }
    }

    fn devices(&mut self, location: &str, devices: &[Device<'_>]) {
        for (index, device) in devices.iter().enumerate() {
            let location = format!("{location}[{index}]");
            let description = device.plugin_id.map_or_else(
                || {
                    format!(
                        "device kind {}",
                        device.builtin_kind.or(device.kind).unwrap_or(0)
                    )
                },
                str::to_owned,
            );
            self.unsupported(&location, &description);
            self.bundle_asset(&format!("{location}.state"), device.state);
            self.bundle_asset(&format!("{location}.preview"), device.preview);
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
                    Some(file) => self.bundle_asset(&format!("{location}.file"), Some(file)),
                    None => self
                        .warnings
                        .push(format!("{location}.file: missing bundle reference.")),
                }
            }
        }
    }

    fn features(&mut self, value: &Value, prefix: &str, keys: &[&str]) {
        for key in keys {
            if value.get(key).is_some_and(|value| {
                !value.is_null() && !value.as_array().is_some_and(Vec::is_empty)
            }) {
                self.unsupported(&format!("{prefix}{key}"), key);
            }
        }
    }

    fn unsupported(&mut self, location: &str, description: &str) {
        self.warnings
            .push(format!("{location}: unsupported feature {description:?}."));
    }

    fn sample(&mut self, location: &str, reference: Option<&str>) {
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

    fn bundle_asset(&mut self, location: &str, reference: Option<&str>) {
        if let Some(reference) = reference.filter(|reference| !reference.is_empty())
            && let Err(error) = self.document.resolve_bundle_file(reference)
        {
            self.warnings
                .push(format!("{location} {reference:?}: {error}"));
        }
    }
}
