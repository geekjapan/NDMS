// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// PPQ note pairing and part layout follow Nota MidiFileReader.cs at ea4778c2.

use std::collections::{BTreeMap, VecDeque};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use ndms_project::{ProjectDocument, ProjectError};
use ndms_transport::{MeterMap, TempoMap, TimeError};
use serde_json::{Value, json};

const MAX_BYTES: u64 = 32 * 1024 * 1024;
const MAX_TRACKS: usize = 4096;
const MAX_EVENTS: usize = 200_000;
const MAX_BEAT: f64 = 100_000_000.0;
const MIN_NOTE: f64 = 1.0 / 64.0;
const DEFAULT_TEMPO: u32 = 500_000;
/// Ticks per beat for a file that declares none (MidiFileReader.cs:70).
const DEFAULT_PPQ: u16 = 480;

#[derive(Debug, thiserror::Error)]
pub enum SmfError {
    #[error("could not read MIDI file {path}: {source}")]
    Io { path: PathBuf, source: io::Error },
    #[error("malformed Standard MIDI File: {0}")]
    Format(&'static str),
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
    /// Separates drums and format 0 parts. Notes play on the track's own channel, as in
    /// MidiFileReader.cs:103, so it is not stored.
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
            "velocity": f32::from(self.velocity) / 127.0,
            "releaseVelocity": f32::from(self.release_velocity) / 127.0,
        })
    }
}

struct Discrete {
    tick: u64,
    channel: u8,
    kind: u8,
    data: [u8; 2],
}

impl Discrete {
    /// A control reaches the same channel as the imported notes, channel 1.
    fn value(&self, ppq: f64) -> Value {
        let mut value = json!({"beat": self.tick as f64 / ppq, "channel": 1});
        let [a, b] = self.data;
        match self.kind {
            0xa0 => {
                value["pitch"] = json!(a);
                value["pressure"] = json!(b);
            }
            0xb0 => {
                value["controller"] = json!(a);
                value["value"] = json!(b);
            }
            0xc0 => value["program"] = json!(a),
            0xd0 => value["channelPressure"] = json!(a),
            _ => value["pitchBend"] = json!(u16::from(a) | u16::from(b) << 7),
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
    /// Reads what a file holds, like MidiFileReader.cs:60: a wrong track count, a truncated or
    /// unterminated track and data after its end leave the readable notes.
    fn parse(data: &[u8]) -> Result<Self, SmfError> {
        if data.len() < 14 || !data.starts_with(b"MThd") {
            return Err(SmfError::Format("missing MThd header"));
        }
        let word = |at: usize| u16::from_be_bytes([data[at], data[at + 1]]);
        let (format, declared, division) = (word(8), word(10), word(12));
        if division & 0x8000 != 0 {
            return Err(SmfError::Unsupported("SMPTE time division"));
        }
        let ppq = if division == 0 { DEFAULT_PPQ } else { division };
        let mut score = Self {
            parts: Vec::new(),
            conductor: Conductor::default(),
            ppq,
            independent_conductors: false,
        };
        let mut rest = Reader(&data[4..]);
        rest.chunk();
        let mut seen = 0;
        let mut work = 0;
        for _ in 0..declared {
            if rest.0.len() < 8 {
                break;
            }
            let id = rest.take(4);
            let events = rest.chunk();
            if id != b"MTrk" {
                continue;
            }
            seen += 1;
            if seen > MAX_TRACKS {
                return Err(SmfError::Limit("track count"));
            }
            let (part, mut conductor) = read_track(Reader(events), ppq, &mut work)?;
            if format == 2 {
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
            if format == 0 {
                split_channels(part, &mut score.parts);
            } else if !part.notes.is_empty() || !part.events.is_empty() {
                score.parts.push(part);
            }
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

/// Unread bytes of a file or a track. Reading past the end yields what is left.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, count: usize) -> &'a [u8] {
        let (head, rest) = self.0.split_at(count.min(self.0.len()));
        self.0 = rest;
        head
    }

    fn byte(&mut self) -> Option<u8> {
        self.take(1).first().copied()
    }

    /// A chunk body behind its 32-bit length.
    fn chunk(&mut self) -> &'a [u8] {
        let length = self
            .take(4)
            .iter()
            .fold(0, |n, byte| n << 8 | usize::from(*byte));
        self.take(length)
    }

    /// A variable-length quantity of at most four bytes.
    fn quantity(&mut self) -> usize {
        let mut value = 0;
        for _ in 0..4 {
            let Some(byte) = self.byte() else { break };
            value = value << 7 | usize::from(byte & 0x7f);
            if byte & 0x80 == 0 {
                break;
            }
        }
        value
    }
}

fn read_track(
    mut track: Reader<'_>,
    ppq: u16,
    work: &mut usize,
) -> Result<(Part, Conductor), SmfError> {
    let mut part = Part::default();
    let mut conductor = Conductor::default();
    let mut open = BTreeMap::<(u8, u8), VecDeque<(u64, u8)>>::new();
    let mut tick = 0_u64;
    let mut running = 0;

    while !track.0.is_empty() {
        tick += track.quantity() as u64;
        let Some(&status) = track.0.first() else {
            break;
        };
        *work += 1;
        if *work > MAX_EVENTS {
            return Err(SmfError::Limit("event count"));
        }
        if tick as f64 / f64::from(ppq) > MAX_BEAT {
            return Err(SmfError::Limit("song duration"));
        }
        if status == 0xff {
            track.byte();
            let Some(kind) = track.byte() else { break };
            let length = track.quantity();
            let whole = length <= track.0.len();
            match (kind, track.take(length)) {
                (0x2f, _) => break,
                (0x03, name) if whole && part.name.is_empty() => {
                    part.name = name
                        .iter()
                        .copied()
                        .map(char::from)
                        .collect::<String>()
                        .trim_matches(['\0', ' '])
                        .to_owned();
                }
                (0x51, &[a, b, c]) if [a, b, c] != [0; 3] => {
                    let tempo = u32::from_be_bytes([0, a, b, c]);
                    conductor.tempos.insert(tick, tempo);
                }
                (0x58, &[n, d, _, _]) if n > 0 && d <= 30 => {
                    conductor.meters.insert(tick, (n, d));
                }
                _ => {}
            }
            continue;
        }
        if matches!(status, 0xf0 | 0xf7) {
            track.byte();
            let length = track.quantity();
            track.take(length);
            continue;
        }
        if status & 0x80 != 0 {
            running = status;
            track.byte();
        } else if running == 0 {
            break;
        }
        let (kind, channel) = (running & 0xf0, running & 0x0f);
        let [a, b] = if matches!(kind, 0xc0 | 0xd0) {
            let &[a] = track.take(1) else { break };
            [a, 0]
        } else {
            let &[a, b] = track.take(2) else { break };
            [a, b]
        };
        // Corrupt files can carry a status bit in their data bytes.
        let data = [a & 0x7f, b.min(127)];
        let key = data[0];
        match kind {
            0x90 if b > 0 => open
                .entry((channel, key))
                .or_default()
                .push_back((tick, data[1])),
            0x80 | 0x90 => {
                if let Some((start, velocity)) =
                    open.get_mut(&(channel, key)).and_then(VecDeque::pop_front)
                {
                    part.notes.push(Note {
                        start,
                        end: tick,
                        pitch: key,
                        channel,
                        velocity,
                        release_velocity: data[1],
                    });
                }
            }
            0xf0 => {}
            _ => part.events.push(Discrete {
                tick,
                channel,
                kind,
                data,
            }),
        }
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
