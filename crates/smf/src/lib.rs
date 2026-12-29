// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// PPQ note pairing and part layout follow Nota MidiFileReader.cs at ea4778c2.

use std::collections::{BTreeMap, VecDeque};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use midly::{Format, MetaMessage, MidiMessage, Timing, TrackEventKind};
use ndms_project::{ProjectDocument, ProjectError};
use ndms_transport::{MeterMap, TempoMap, TimeError};
use serde_json::{Value, json};

const MAX_BYTES: u64 = 32 * 1024 * 1024;
const MAX_TRACKS: usize = 4096;
const MAX_EVENTS: usize = 200_000;
const MAX_BEAT: f64 = 100_000_000.0;
const MIN_NOTE: f64 = 1.0 / 64.0;
const DEFAULT_TEMPO: u32 = 500_000;

#[derive(Debug, thiserror::Error)]
pub enum SmfError {
    #[error("could not read MIDI file {path}: {source}")]
    Io { path: PathBuf, source: io::Error },
    #[error("malformed Standard MIDI File: {0}")]
    Format(&'static str),
    #[error("malformed Standard MIDI File: {0}")]
    Parse(#[from] midly::Error),
    #[error("unsupported MIDI file: {0}")]
    Unsupported(&'static str),
    #[error("MIDI file exceeds the import limit: {0}")]
    Limit(&'static str),
    #[error("MIDI file contains no notes")]
    Empty,
    #[error("invalid MIDI import placement beat")]
    Placement,
    #[error(transparent)]
    Project(#[from] ProjectError),
    #[error(transparent)]
    Time(#[from] TimeError),
}

/// Creates an unsaved project with the file's tracks and transport map.
pub fn import_smf(path: &Path) -> Result<ProjectDocument, SmfError> {
    let data = read_file(path)?;
    let score = Score::parse(&data)?;
    score.project(&ProjectDocument::new(), file_label(path), 0.0, true)
}

/// Appends separate instrument tracks at the requested beat and keeps the project's transport map.
pub fn import_smf_into(
    doc: &ProjectDocument,
    path: &Path,
    start_beat: f64,
) -> Result<ProjectDocument, SmfError> {
    if !start_beat.is_finite() || !(0.0..=MAX_BEAT).contains(&start_beat) {
        return Err(SmfError::Placement);
    }
    let data = read_file(path)?;
    let score = Score::parse(&data)?;
    score.project(doc, file_label(path), start_beat, false)
}

pub struct SmfClips {
    pub name: String,
    pub length_beats: f64,
    pub parts: Vec<SmfPart>,
}

pub struct SmfPart {
    pub name: String,
    pub drums: bool,
    pub notes: Vec<Value>,
}

/// Read the note-bearing parts for a drop into an existing project. Its transport
/// and devices decide how to play the clip, independently of the file's conductor.
pub fn read_clip_parts(path: &Path) -> Result<SmfClips, SmfError> {
    let data = read_file(path)?;
    let score = Score::parse(&data)?;
    let ppq = f64::from(score.ppq);
    let mut parts = Vec::new();
    let mut end: f64 = 0.0;
    for part in score
        .parts
        .into_iter()
        .filter(|part| !part.notes.is_empty())
    {
        let drums = part.is_drums();
        let mut name = part.label(parts.len());
        name.retain(|ch| ch != '\0');
        if name.trim().is_empty() {
            name = format!("Part {}", parts.len() + 1);
        }
        let notes = part
            .notes
            .into_iter()
            .map(|note| {
                end = end.max(note.start as f64 / ppq + note.duration(ppq));
                note.value(ppq)
            })
            .collect();
        parts.push(SmfPart { name, drums, notes });
    }
    Ok(SmfClips {
        name: {
            let label = file_label(path);
            if label.trim().is_empty() {
                "MIDI"
            } else {
                label
            }
            .to_owned()
        },
        length_beats: rounded_clip_length(end),
        parts,
    })
}

fn rounded_clip_length(end: f64) -> f64 {
    (4.0 * (end / 4.0 - 1e-9).ceil()).max(4.0)
}

fn read_file(path: &Path) -> Result<Vec<u8>, SmfError> {
    let io = |source| SmfError::Io {
        path: path.to_owned(),
        source,
    };
    let metadata = fs::metadata(path).map_err(io)?;
    if !metadata.is_file() {
        return Err(SmfError::Format("expected a regular file"));
    }
    if metadata.len() > MAX_BYTES {
        return Err(SmfError::Limit("file size"));
    }
    let mut data = Vec::new();
    File::open(path)
        .map_err(io)?
        .take(MAX_BYTES + 1)
        .read_to_end(&mut data)
        .map_err(io)?;
    if data.len() as u64 > MAX_BYTES {
        return Err(SmfError::Limit("file size"));
    }
    Ok(data)
}

fn file_label(path: &Path) -> &str {
    path.file_stem()
        .and_then(|name| name.to_str())
        .unwrap_or("MIDI")
}

#[derive(Clone, Copy)]
struct Note {
    start: u64,
    end: u64,
    pitch: u8,
    channel: u8,
    velocity: u8,
    release_velocity: u8,
}

impl Note {
    fn duration(self, ppq: f64) -> f64 {
        ((self.end - self.start) as f64 / ppq).max(MIN_NOTE)
    }

    fn value(self, ppq: f64) -> Value {
        json!({
            "start": self.start as f64 / ppq,
            "length": self.duration(ppq),
            "pitch": self.pitch,
            "channel": self.channel + 1,
            "velocity": f32::from(self.velocity) / 127.0,
            "releaseVelocity": f32::from(self.release_velocity) / 127.0,
        })
    }
}

struct Discrete {
    tick: u64,
    channel: u8,
    event: MidiMessage,
}

impl Discrete {
    fn value(&self, ppq: f64) -> Value {
        let mut value = json!({"beat": self.tick as f64 / ppq, "channel": self.channel + 1});
        match self.event {
            MidiMessage::Controller {
                controller,
                value: data,
            } => {
                value["controller"] = json!(controller.as_int());
                value["value"] = json!(data.as_int());
            }
            MidiMessage::ProgramChange { program } => value["program"] = json!(program.as_int()),
            MidiMessage::Aftertouch { key, vel } => {
                value["pitch"] = json!(key.as_int());
                value["pressure"] = json!(vel.as_int());
            }
            MidiMessage::ChannelAftertouch { vel } => {
                value["channelPressure"] = json!(vel.as_int())
            }
            MidiMessage::PitchBend { bend } => value["pitchBend"] = json!(bend.0.as_int()),
            MidiMessage::NoteOn { .. } | MidiMessage::NoteOff { .. } => unreachable!(),
        }
        value
    }
}

#[derive(Default)]
struct Part {
    name: String,
    notes: Vec<Note>,
    events: Vec<Discrete>,
}

impl Part {
    fn label(&self, index: usize) -> String {
        if self.name.is_empty() {
            format!("Part {}", index + 1)
        } else {
            self.name.clone()
        }
    }

    fn is_drums(&self) -> bool {
        !self.notes.is_empty() && self.notes.iter().all(|note| note.channel == 9)
    }

    fn track(
        &self,
        index: usize,
        file: &str,
        multi: bool,
        ppq: f64,
        start: f64,
        span: f64,
    ) -> Value {
        let label = self.label(index);
        let (track, clip) = if multi {
            (label.clone(), format!("{file} · {label}"))
        } else {
            (file.to_owned(), file.to_owned())
        };
        json!({
            "type": 1,
            "name": track,
            "instrument": {"kind": if self.is_drums() { 12 } else { 6 }},
            "midiClips": [{
                "name": clip,
                "active": true,
                "startBeat": start,
                "lengthBeats": span,
                "notes": self.notes.iter().map(|note| note.value(ppq)).collect::<Vec<_>>(),
                "events": self.events.iter().map(|event| event.value(ppq)).collect::<Vec<_>>()
            }]
        })
    }
}

#[derive(Default, PartialEq)]
struct Conductor {
    tempos: BTreeMap<u64, u32>,
    meters: BTreeMap<u64, (u8, u8)>,
}

struct Score {
    parts: Vec<Part>,
    conductor: Conductor,
    ppq: u16,
    independent_conductors: bool,
}

impl Score {
    fn parse(data: &[u8]) -> Result<Self, SmfError> {
        if !data.starts_with(b"MThd") {
            return Err(SmfError::Format("missing MThd header"));
        }
        let (header, tracks) = midly::parse(data)?;
        let ppq = match header.timing {
            Timing::Metrical(ppq) if ppq.as_int() > 0 => ppq.as_int(),
            Timing::Metrical(_) => return Err(SmfError::Format("zero ticks per beat")),
            Timing::Timecode(..) => return Err(SmfError::Unsupported("SMPTE time division")),
        };
        let (declared, _) = tracks.size_hint();
        if declared == 0 || (header.format == Format::SingleTrack && declared != 1) {
            return Err(SmfError::Format("invalid header track count"));
        }
        if declared > MAX_TRACKS {
            return Err(SmfError::Limit("track count"));
        }
        let mut score = Self {
            parts: Vec::new(),
            conductor: Conductor::default(),
            ppq,
            independent_conductors: false,
        };
        let mut seen = 0;
        let mut work = 0;
        for events in tracks {
            seen += 1;
            if seen > declared {
                return Err(SmfError::Format("more tracks than declared"));
            }
            let (part, mut conductor) = read_track(events?, ppq, &mut work)?;
            if header.format == Format::Sequential {
                conductor.normalize();
                if seen == 1 {
                    score.conductor = conductor;
                } else if score.conductor != conductor {
                    score.independent_conductors = true;
                }
            } else {
                score.conductor.tempos.extend(conductor.tempos);
                score.conductor.meters.extend(conductor.meters);
            }
            if header.format == Format::SingleTrack {
                split_channels(part, &mut score.parts);
            } else if !part.notes.is_empty() || !part.events.is_empty() {
                score.parts.push(part);
            }
        }
        if seen != declared {
            return Err(SmfError::Format("fewer tracks than declared"));
        }
        if score.parts.iter().all(|part| part.notes.is_empty()) {
            return Err(SmfError::Empty);
        }
        Ok(score)
    }

    fn project(
        &self,
        doc: &ProjectDocument,
        file: &str,
        start: f64,
        use_conductor: bool,
    ) -> Result<ProjectDocument, SmfError> {
        let mut manifest = doc.manifest().clone();
        if use_conductor {
            if self.independent_conductors {
                return Err(SmfError::Unsupported(
                    "format 2 tracks have independent tempo or meter maps",
                ));
            }
            self.conductor.apply(&mut manifest, self.ppq)?;
        }
        let ppq = f64::from(self.ppq);
        let end_note = self
            .parts
            .iter()
            .flat_map(|p| &p.notes)
            .map(|note| note.start as f64 / ppq + note.duration(ppq))
            .fold(0.0, f64::max);
        let end_event = self
            .parts
            .iter()
            .flat_map(|p| &p.events)
            .map(|e| e.tick as f64 / ppq)
            .max_by(f64::total_cmp);
        let end = end_event.map_or(end_note, |beat| end_note.max(beat + 1.0 / ppq));
        let span = rounded_clip_length(end);
        if start + span > MAX_BEAT {
            return Err(SmfError::Placement);
        }
        let parts = manifest["tracks"]
            .as_array_mut()
            .ok_or(SmfError::Format("project tracks are missing"))?;
        let multi = self.parts.len() > 1;
        parts.extend(
            self.parts
                .iter()
                .enumerate()
                .map(|(index, part)| part.track(index, file, multi, ppq, start, span)),
        );
        Ok(doc.with_manifest(manifest)?)
    }
}

fn read_track(
    events: midly::EventIter<'_>,
    ppq: u16,
    work: &mut usize,
) -> Result<(Part, Conductor), SmfError> {
    let mut part = Part::default();
    let mut conductor = Conductor::default();
    let mut open = BTreeMap::<(u8, u8), VecDeque<(u64, u8)>>::new();
    let mut tick = 0_u64;
    let mut ended = false;

    for event in events.bytemapped() {
        *work += 1;
        if *work > MAX_EVENTS {
            return Err(SmfError::Limit("event count"));
        }
        let (encoded, event) = event?;
        if ended {
            return Err(SmfError::Format("data after end-of-track event"));
        }
        tick = tick
            .checked_add(u64::from(event.delta.as_int()))
            .ok_or(SmfError::Limit("tick position"))?;
        if tick as f64 / f64::from(ppq) > MAX_BEAT {
            return Err(SmfError::Limit("song duration"));
        }
        let fixed_length = match encoded {
            [0xff, 0x2f, ..] => Some(0),
            [0xff, 0x51, ..] => Some(3),
            [0xff, 0x58, ..] => Some(4),
            _ => None,
        };
        if let Some(expected) = fixed_length {
            let bytes = &encoded[2..];
            let actual = bytes
                .iter()
                .position(|byte| *byte < 0x80)
                .map(|end| bytes.len() - end - 1);
            if actual != Some(expected) {
                return Err(SmfError::Format(
                    "invalid length of a fixed-size meta event",
                ));
            }
        }
        match event.kind {
            TrackEventKind::Midi { channel, message } => {
                let channel = channel.as_int();
                let (key, release_velocity) = match message {
                    MidiMessage::NoteOn { key, vel } if vel.as_int() > 0 => {
                        open.entry((channel, key.as_int()))
                            .or_default()
                            .push_back((tick, vel.as_int()));
                        continue;
                    }
                    MidiMessage::NoteOn { key, vel } | MidiMessage::NoteOff { key, vel } => {
                        (key.as_int(), vel.as_int())
                    }
                    _ => {
                        part.events.push(Discrete {
                            tick,
                            channel,
                            event: message,
                        });
                        continue;
                    }
                };
                if let Some((start, velocity)) =
                    open.get_mut(&(channel, key)).and_then(VecDeque::pop_front)
                {
                    part.notes.push(Note {
                        start,
                        end: tick,
                        pitch: key,
                        channel,
                        velocity,
                        release_velocity,
                    });
                }
            }
            TrackEventKind::Meta(MetaMessage::TrackName(name)) if part.name.is_empty() => {
                part.name = name
                    .iter()
                    .copied()
                    .map(char::from)
                    .collect::<String>()
                    .trim_matches(['\0', ' '])
                    .to_owned();
            }
            TrackEventKind::Meta(MetaMessage::Tempo(tempo)) => {
                let tempo = tempo.as_int();
                if tempo == 0 {
                    return Err(SmfError::Format("zero microseconds per beat"));
                }
                conductor.tempos.insert(tick, tempo);
            }
            TrackEventKind::Meta(MetaMessage::TimeSignature(n, d, _, _)) => {
                if n == 0 || d > 30 {
                    return Err(SmfError::Format("invalid time signature"));
                }
                conductor.meters.insert(tick, (n, d));
            }
            TrackEventKind::Meta(MetaMessage::EndOfTrack) => ended = true,
            _ => {}
        }
    }
    if !ended {
        return Err(SmfError::Format("missing end-of-track event"));
    }
    for ((channel, pitch), held) in open {
        for (start, velocity) in held {
            part.notes.push(Note {
                start,
                end: tick.max(start + u64::from(ppq) / 4),
                pitch,
                channel,
                velocity,
                release_velocity: 0,
            });
        }
    }
    part.notes.sort_by_key(|note| note.start);
    Ok((part, conductor))
}

fn split_channels(part: Part, output: &mut Vec<Part>) {
    let count = part
        .notes
        .iter()
        .fold(0u16, |mask, note| mask | (1 << note.channel))
        .count_ones();
    if count <= 1 {
        output.push(part);
        return;
    }
    let mut channels: [Part; 16] = std::array::from_fn(|i| Part {
        name: if i == 9 {
            "Drums".into()
        } else {
            format!("Ch {}", i + 1)
        },
        ..Part::default()
    });
    for note in part.notes {
        channels[usize::from(note.channel)].notes.push(note);
    }
    for event in part.events {
        channels[usize::from(event.channel)].events.push(event);
    }
    output.extend(
        channels
            .into_iter()
            .filter(|part| !part.notes.is_empty() || !part.events.is_empty()),
    );
}

impl Conductor {
    fn normalize(&mut self) {
        let mut last = DEFAULT_TEMPO;
        self.tempos
            .retain(|_, tempo| std::mem::replace(&mut last, *tempo) != *tempo);
        let mut last = (4, 2);
        self.meters
            .retain(|_, meter| std::mem::replace(&mut last, *meter) != *meter);
    }

    fn apply(&self, manifest: &mut Value, ppq: u16) -> Result<(), SmfError> {
        let tempo = |micros: u32| 60_000_000.0 / f64::from(micros);
        let initial = tempo(self.tempos.get(&0).copied().unwrap_or(DEFAULT_TEMPO));
        manifest["transport"]["bpm"] = json!(initial);
        let mut points = vec![json!({"beat":0, "value": initial, "curve":0})];
        let mut last = initial;
        for (&tick, &micros) in self.tempos.range(1..) {
            let value = tempo(micros);
            if value == last {
                continue;
            }
            let beat = tick as f64 / f64::from(ppq);
            points.push(json!({"beat":beat, "value":last, "curve":0}));
            points.push(json!({"beat":beat, "value":value, "curve":0}));
            last = value;
        }
        if points.len() > 1 {
            if points
                .iter()
                .any(|point| !(20.0..=300.0).contains(&point["value"].as_f64().unwrap()))
            {
                return Err(SmfError::Unsupported("tempo change outside 20–300 BPM"));
            }
            manifest["master"]["automation"] = json!([{"target":6,"points":points}]);
        }
        TempoMap::from_manifest(manifest)?;

        let mut signature = self.meters.get(&0).copied().unwrap_or((4, 2));
        manifest["transport"]["timeSigNumerator"] = json!(signature.0);
        manifest["transport"]["timeSigDenominator"] = json!(1u32 << signature.1);
        let mut markers =
            vec![json!({"bar":0,"numerator":signature.0,"denominator": 1u32 << signature.1})];
        let mut bar = 0_u64;
        let mut previous_tick = 0;
        for (&tick, &(n, d)) in self.meters.range(1..) {
            if signature == (n, d) {
                continue;
            }
            let delta = u128::from(tick - previous_tick) << signature.1;
            let bar_ticks = 4 * u128::from(ppq) * u128::from(signature.0);
            if !delta.is_multiple_of(bar_ticks) {
                return Err(SmfError::Unsupported("time signature change inside a bar"));
            }
            bar += u64::try_from(delta / bar_ticks).map_err(|_| SmfError::Limit("bar position"))?;
            markers.push(json!({"bar":bar,"numerator":n,"denominator":1_u32 << d}));
            previous_tick = tick;
            signature = (n, d);
        }
        if markers.len() > 1 {
            manifest["transport"]["meterMarkers"] = json!(markers);
        }
        MeterMap::stored(manifest)?;
        MeterMap::from_manifest(manifest)?;
        Ok(())
    }
}
