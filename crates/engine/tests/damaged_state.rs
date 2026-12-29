// SPDX-License-Identifier: AGPL-3.0-only

//! A damaged saved state must cost only its own device. Each case pairs damaged bytes with the
//! valid bytes that mean what the pinned Nota reads from them (`setState` of each device at
//! ea4778c2). Both songs must sound the same, and the damaged one must name its device.

use std::fs;

use ndms_engine::Renderer;
use ndms_instruments::{REGISTRATIONS, parameter_values, with_parameter_value};
use ndms_media::Audio;
use ndms_project::ProjectDocument;
use ndms_racks::{Chain, Child, Payload, RackKind, RackState};
use serde_json::{Value, json};

const RATE: u32 = 48_000;
const FRAMES: usize = 6_144;

/// A name, the damaged bytes, and the bytes that read the same. Empty bytes mean the defaults.
type Case = (&'static str, Vec<u8>, Vec<u8>);

fn floats(values: impl IntoIterator<Item = f32>) -> Vec<u8> {
    values.into_iter().flat_map(f32::to_le_bytes).collect()
}

/// Every control a little away from its default, so that a lost value is heard.
fn moved(kind: i32) -> Vec<f32> {
    parameter_values(kind, None)
        .unwrap()
        .into_iter()
        .enumerate()
        .map(|(index, value)| match index % 5 {
            0 => (value + 0.07).min(1.0),
            3 => (value - 0.05).max(0.0),
            _ => value,
        })
        .collect()
}

/// Synth.cpp 87-96 and its siblings read the floats that fit and skip the others.
fn float_cases(kind: i32) -> Vec<Case> {
    let values = moved(kind);
    let state = floats(values.clone());
    let kept = values.len() / 2;
    let mut spoiled = values.clone();
    let mut mended = values.clone();
    for (index, bad) in [(1, f32::NAN), (values.len() - 1, f32::INFINITY)] {
        spoiled[index] = bad;
        mended[index] = parameter_values(kind, None).unwrap()[index];
    }
    let mut long = state.clone();
    long.extend([9; 5]);
    vec![
        (
            "cut",
            state[..kept * 4 + 3].to_vec(),
            state[..kept * 4].to_vec(),
        ),
        ("not a number", floats(spoiled), floats(mended)),
        ("too long", long, state),
        ("three bytes", vec![0xa5; 3], Vec::new()),
    ]
}

fn sine_table(frames: usize) -> Vec<f32> {
    (0..frames * 2048)
        .map(|i| {
            let phase = (i % 2048) as f32 / 2048.0 * std::f32::consts::TAU;
            (phase.sin() + (phase * 3.0).sin() * 0.4) * 0.6
        })
        .collect()
}

/// WavetableParams.cpp 353-428.
fn aurora_cases() -> Vec<Case> {
    let params = floats(moved(5));
    let section = |version: u32, active: u8, frames: u32, samples: &[f32], extra: &[u8]| {
        let mut bytes = params.clone();
        let start = bytes.len();
        bytes.extend(b"AWT1");
        bytes.extend(version.to_le_bytes());
        bytes.extend([active, 0, 1, 0, 0]);
        bytes.extend(4_u16.to_le_bytes());
        bytes.extend(b"Test");
        bytes.extend([1, 0, 0]);
        bytes.extend(frames.to_le_bytes());
        bytes.extend(floats(samples.iter().copied()));
        bytes.extend([0, 0, 0]);
        bytes.extend(extra);
        bytes.extend(((bytes.len() - start) as u32).to_le_bytes());
        bytes.extend(b"AWT1");
        bytes
    };
    let table = sine_table(2);
    let valid = section(1, 1, 2, &table, &[]);
    let mut spoiled = table.clone();
    let mut silenced = table.clone();
    spoiled[700] = f32::NAN;
    silenced[700] = 0.0;
    let mut cases = float_cases(5);
    cases.extend([
        (
            "cut tables",
            valid[..valid.len() - 3].to_vec(),
            params.clone(),
        ),
        (
            "newer tables",
            section(2, 1, 2, &table, &[]),
            params.clone(),
        ),
        (
            "no table frames",
            section(1, 1, 0, &[], &[]),
            params.clone(),
        ),
        ("table flag", section(1, 7, 2, &table, &[]), valid.clone()),
        (
            "bytes after the tables",
            section(1, 1, 2, &table, &[1, 2]),
            valid,
        ),
        (
            "table sample",
            section(1, 1, 2, &spoiled, &[]),
            section(1, 1, 2, &silenced, &[]),
        ),
    ]);
    cases
}

const CELLS: usize = 4 * 8 * 16;
const CONTROLS: usize = 95;

/// One hit per cell, unlike the pattern of a new device.
fn rhythm(values: &[f32], cells: usize, tail: &[u8]) -> Vec<u8> {
    let start = with_parameter_value(12, None, 0, 0.5).unwrap();
    let first = 4 + CONTROLS * 4 + 4;
    let mut bytes = b"RTH4".to_vec();
    bytes.extend(floats(values.iter().copied()));
    bytes.extend([0; 4]);
    for cell in 0..CELLS {
        if cell < cells {
            bytes.extend([u8::from(cell % 3 == 0), 180, u8::from(cell % 6 == 0)]);
        } else {
            bytes.extend(&start[first + cell * 3..][..3]);
        }
    }
    bytes.extend([0; 8]);
    bytes.extend(tail);
    bytes
}

/// RhythmMachine.cpp 499-625.
fn rhythm_cases() -> Vec<Case> {
    let values = moved(12);
    let defaults = parameter_values(12, None).unwrap();
    let whole = rhythm(&values, CELLS, &[]);
    let first = 4 + CONTROLS * 4 + 4;
    let mut early = values[..20].to_vec();
    early.extend(&defaults[20..]);
    let effect = |kind: u32, params: &[f32]| {
        let mut bytes = kind.to_le_bytes().to_vec();
        bytes.push(0);
        bytes.extend((params.len() as u32).to_le_bytes());
        bytes.extend(floats(params.iter().copied()));
        bytes
    };
    let effects = |chain: &[Vec<u8>], kit: &[u8]| {
        let mut bytes = b"RFX1".to_vec();
        bytes.push(chain.len() as u8);
        bytes.extend(chain.concat());
        bytes.extend([0; 7]);
        bytes.extend((kit.len() as u32).to_le_bytes());
        bytes.extend(kit);
        bytes
    };
    let gain = effect(4, &[-9.0]);
    let macros = |count: u32, low: f32| {
        let mut bytes = effects(std::slice::from_ref(&gain), b"");
        bytes.extend(b"RMC1");
        bytes.extend(count.to_le_bytes());
        for word in [0_u32, 0, u32::MAX, 59, low.to_bits(), 1_f32.to_bits(), 0] {
            bytes.extend(word.to_le_bytes());
        }
        bytes.extend([0; 32]);
        bytes
    };
    let mut source = whole.clone();
    source[first + CELLS * 3 + 2] = 9;
    let mut mended = whole.clone();
    mended[first + CELLS * 3 + 2] = 1;
    let mut trailing = whole.clone();
    trailing.extend(b"what");
    let many = vec![gain.clone(); 10];
    let mut long: Vec<f32> = ndms_effects::builtin_parameters(4)
        .unwrap()
        .iter()
        .map(|info| info.default)
        .collect();
    long[0] = -9.0;
    long.extend([0.0; 2]);
    vec![
        ("three bytes", vec![0xa5; 3], Vec::new()),
        ("unknown tag", b"RTH9 and more".to_vec(), Vec::new()),
        (
            "cut in the controls",
            whole[..4 + 20 * 4 + 2].to_vec(),
            rhythm(&early, 0, &[]),
        ),
        (
            "cut in the pattern",
            whole[..first + 40 * 3 + 1].to_vec(),
            rhythm(&values, 40, &[]),
        ),
        ("source flag", source, mended),
        ("bytes at the end", trailing, whole.clone()),
        (
            "unknown pad effect",
            rhythm(
                &values,
                CELLS,
                &effects(&[effect(999, &[0.5]), gain.clone()], b"kit"),
            ),
            rhythm(
                &values,
                CELLS,
                &effects(std::slice::from_ref(&gain), b"kit"),
            ),
        ),
        (
            "too many pad effects",
            rhythm(&values, CELLS, &effects(&many, b"")),
            rhythm(&values, CELLS, &effects(&many[..8], b"")),
        ),
        (
            "too many effect controls",
            rhythm(&values, CELLS, &effects(&[effect(4, &long)], b"")),
            rhythm(
                &values,
                CELLS,
                &effects(&[effect(4, &long[..long.len() - 2])], b""),
            ),
        ),
        (
            "cut macro links",
            rhythm(&values, CELLS, &macros(1, 0.25)[..60]),
            rhythm(&values, CELLS, &effects(std::slice::from_ref(&gain), b"")),
        ),
    ]
}

fn mosaic(version: u32, count: u32, values: &[f32], size: u32, text: &[u8]) -> Vec<u8> {
    let mut bytes = b"MOSC".to_vec();
    bytes.extend(version.to_le_bytes());
    bytes.extend(count.to_le_bytes());
    bytes.extend(floats(values.iter().copied()));
    bytes.extend(size.to_le_bytes());
    bytes.extend(text);
    bytes
}

/// Mosaic.cpp 190-215.
fn mosaic_cases() -> Vec<Case> {
    let values = moved(17);
    let count = values.len() as u32;
    let text = b"mosaic 1\nfile samples:tone.wav\nzone f=0 lm=1\n";
    let size = text.len() as u32;
    let whole = mosaic(1, count, &values, size, text);
    let mut spoiled = values.clone();
    spoiled[2] = f32::NAN;
    let mut mended = values.clone();
    mended[2] = parameter_values(17, None).unwrap()[2];
    let mut more = values.clone();
    more.extend([0.1, 0.9]);
    let mut wrong_tag = whole.clone();
    wrong_tag[0] = b'X';
    let mut trailing = whole.clone();
    trailing.extend(b"tail");
    let mut path =
        b"mosaic 1\nfile samples:tone.wav\nfile samples:%FF.wav\nzone f=0 lm=1\n".to_vec();
    let damaged_path = mosaic(1, count, &values, path.len() as u32, &path);
    path.splice(31..52, []);
    vec![
        ("eleven bytes", whole[..11].to_vec(), Vec::new()),
        ("unknown tag", wrong_tag, Vec::new()),
        (
            "cut in the controls",
            whole[..12 + 3 * 4 + 1].to_vec(),
            mosaic(1, 3, &values[..3], 0, b""),
        ),
        (
            "program longer than the file",
            mosaic(1, count, &values, size + 1, text),
            mosaic(1, count, &values, 0, b""),
        ),
        (
            "newer version",
            mosaic(2, count, &values, size, text),
            whole.clone(),
        ),
        (
            "more controls",
            mosaic(1, count + 2, &more, size, text),
            whole.clone(),
        ),
        (
            "not a number",
            mosaic(1, count, &spoiled, size, text),
            mosaic(1, count, &mended, size, text),
        ),
        ("bytes at the end", trailing, whole.clone()),
        ("unreadable sample path", damaged_path, whole),
    ]
}

/// Twin.cpp 757-804 and TwinSeq.cpp 86-107.
fn twin_cases() -> Vec<Case> {
    let values = moved(18);
    let head = |count: u32, values: &[f32]| {
        let mut bytes = b"TWN1".to_vec();
        bytes.extend(count.to_le_bytes());
        bytes.extend(floats(values.iter().copied()));
        bytes
    };
    let count = values.len() as u32;
    let whole = head(count, &values);
    let mut patterns = whole.clone();
    patterns.extend(100_u32.to_le_bytes());
    patterns.extend(b"TWP1");
    patterns.extend([7; 96]);
    let mut short = whole.clone();
    short.extend(5_000_u32.to_le_bytes());
    vec![
        ("seven bytes", whole[..7].to_vec(), Vec::new()),
        ("unknown tag", vec![0xa5; 64], Vec::new()),
        (
            "cut in the controls",
            whole[..8 + 50 * 4 + 1].to_vec(),
            head(50, &values[..50]),
        ),
        ("cut patterns", patterns, whole.clone()),
        ("missing patterns", short, whole),
    ]
}

fn instrument_cases(kind: i32) -> Vec<Case> {
    match kind {
        5 => aurora_cases(),
        12 => rhythm_cases(),
        17 => mosaic_cases(),
        18 => twin_cases(),
        kind => float_cases(kind),
    }
}

fn chamber(version: u32, present: u32, frames: u32, samples: &[f32]) -> Vec<u8> {
    let mut bytes = b"CHMB".to_vec();
    bytes.extend(version.to_le_bytes());
    bytes.extend(present.to_le_bytes());
    bytes.extend(4_u32.to_le_bytes());
    bytes.extend(b"Room");
    bytes.extend((RATE as f32).to_le_bytes());
    bytes.extend(1_u32.to_le_bytes());
    bytes.extend(frames.to_le_bytes());
    bytes.extend(floats(samples.iter().copied()));
    bytes
}

/// Chamber.cpp 642-685.
fn chamber_cases() -> Vec<Case> {
    let response: Vec<f32> = (0..600)
        .map(|i| (-(i as f32) / 120.0).exp() * if i % 7 == 0 { 0.8 } else { -0.1 })
        .collect();
    let whole = chamber(1, 1, 600, &response);
    let mut spoiled = response.clone();
    let mut silenced = response.clone();
    spoiled[60] = f32::NAN;
    silenced[60] = 0.0;
    let mut trailing = whole.clone();
    trailing.extend([1, 2, 3]);
    vec![
        ("unknown tag", vec![0xa5; 64], Vec::new()),
        ("seven bytes", vec![0xa5; 7], Vec::new()),
        ("cut sound", whole[..whole.len() - 9].to_vec(), Vec::new()),
        (
            "newer version",
            chamber(2, 1, 600, &response),
            whole.clone(),
        ),
        (
            "presence flag",
            chamber(1, 9, 600, &response),
            whole.clone(),
        ),
        ("bytes at the end", trailing, whole),
        (
            "not a number",
            chamber(1, 1, 600, &spoiled),
            chamber(1, 1, 600, &silenced),
        ),
    ]
}

fn strata(header: [i32; 5], layers: &[(f32, i32, i32)], samples: &[f32]) -> Vec<u8> {
    let mut bytes: Vec<u8> = header.into_iter().flat_map(i32::to_le_bytes).collect();
    for (gain, muted, status) in layers {
        bytes.extend(gain.to_le_bytes());
        bytes.extend(muted.to_le_bytes());
        bytes.extend(status.to_le_bytes());
    }
    bytes.extend(floats(samples.iter().copied()));
    bytes
}

/// Strata.cpp 371-423.
fn strata_cases() -> Vec<Case> {
    let rate = RATE as i32;
    let sound: Vec<f32> = (0..1_600)
        .map(|i| ((i / 2) as f32 * 0.05).sin() * 0.3)
        .collect();
    let layer = [(0.0, 0, 1)];
    let whole = strata([1, rate, 800, 1, 1], &layer, &sound);
    let mut half = sound.clone();
    half[900..].fill(0.0);
    let mut spoiled = sound.clone();
    let mut silenced = sound.clone();
    spoiled[31] = f32::NEG_INFINITY;
    silenced[31] = 0.0;
    vec![
        ("nineteen bytes", whole[..19].to_vec(), Vec::new()),
        (
            "cut sound",
            whole[..32 + 900 * 4 + 2].to_vec(),
            strata([1, rate, 800, 1, 1], &layer, &half),
        ),
        (
            "cut layer table",
            whole[..30].to_vec(),
            strata([1, rate, 800, 1, 0], &[], &[]),
        ),
        (
            "newer version",
            strata([2, rate, 800, 1, 1], &layer, &sound),
            whole.clone(),
        ),
        (
            "no bars",
            strata([1, rate, 800, 0, 1], &layer, &sound),
            whole.clone(),
        ),
        (
            "layer flags",
            strata([1, rate, 800, 1, 1], &[(0.0, 5, 1)], &sound),
            strata([1, rate, 800, 1, 1], &[(0.0, 1, 1)], &sound),
        ),
        (
            "not a number",
            strata([1, rate, 800, 1, 1], &layer, &spoiled),
            strata([1, rate, 800, 1, 1], &layer, &silenced),
        ),
    ]
}

struct Bench {
    _dir: tempfile::TempDir,
    doc: ProjectDocument,
}

#[derive(Clone, Copy, Debug)]
enum Place {
    Instrument,
    Track,
    Master,
    InstrumentRack,
    DrumRack,
    EffectRack,
    RackEffect,
}

impl Bench {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("synthetic.nota");
        fs::create_dir_all(root.join("samples")).unwrap();
        Audio {
            sample_rate: RATE,
            frames: (0..FRAMES)
                .map(|i| {
                    let phase = i as f32 * std::f32::consts::TAU / RATE as f32;
                    [(phase * 220.0).sin() * 0.3, (phase * 331.0).sin() * 0.2]
                })
                .collect(),
        }
        .write_wav(&root.join("samples/tone.wav"))
        .unwrap();
        fs::write(
            root.join("project.json"),
            r#"{"formatVersion":39,"tracks":[]}"#,
        )
        .unwrap();
        let doc = ProjectDocument::open(&root).unwrap();
        Self { _dir: dir, doc }
    }

    /// One song with the device under test and another track that must keep playing.
    fn song(&self, place: Place, kind: i32, state: &[u8]) -> ProjectDocument {
        let child = |kind| Child {
            kind,
            payload: Payload::Bytes(state.to_vec()),
            ..Default::default()
        };
        let rack = |rack: RackKind, chain: Chain| {
            let mut state = RackState::empty(rack);
            state.chains.push(Chain {
                name: "Snare".into(),
                ..chain
            });
            state.encode().unwrap()
        };
        let bytes = match place {
            Place::Instrument | Place::Track | Place::Master => state.to_vec(),
            Place::InstrumentRack | Place::DrumRack => rack(
                if matches!(place, Place::DrumRack) {
                    RackKind::Drum
                } else {
                    RackKind::Instrument
                },
                Chain {
                    trigger: 60,
                    instrument: child(kind),
                    ..Default::default()
                },
            ),
            Place::EffectRack => rack(
                RackKind::Audio,
                Chain {
                    effects: vec![child(kind)],
                    ..Default::default()
                },
            ),
            Place::RackEffect => rack(
                RackKind::Instrument,
                Chain {
                    instrument: Child {
                        kind: 0,
                        ..Default::default()
                    },
                    effects: vec![child(kind)],
                    ..Default::default()
                },
            ),
        };
        let (doc, reference) = if bytes.is_empty() {
            (self.doc.clone(), Value::Null)
        } else {
            let (doc, reference) = self.doc.with_plugin_state(&bytes).unwrap();
            (doc, json!(reference))
        };
        let notes = |instrument: Value| {
            json!({"name":"Drum bus", "type":1, "instrument":instrument, "midiEffects":[],
                "devices":[], "midiClips":[{"startBeat":0,"lengthBeats":1,
                    "notes":[{"pitch":60,"start":0,"length":0.1,"velocity":0.8}]}]})
        };
        let audio = |devices: Value| {
            json!({"name":"Drum bus","audioClips":[{"sample":"samples/tone.wav","startBeat":0}],
                "devices":devices})
        };
        let first = match place {
            Place::Instrument => notes(json!({"kind":kind,"state":reference})),
            Place::Track => audio(json!([{"builtinKind":kind,"state":reference}])),
            Place::Master => audio(json!([])),
            Place::InstrumentRack | Place::RackEffect => notes(json!({"kind":3,"state":reference})),
            Place::DrumRack => notes(json!({"kind":4,"state":reference})),
            Place::EffectRack => audio(json!([{"builtinKind":5,"state":reference}])),
        };
        let master = if matches!(place, Place::Master) {
            json!([{"builtinKind":kind,"state":reference}])
        } else {
            json!([])
        };
        let other = json!({"audioClips":[{"sample":"samples/tone.wav","startBeat":0.05}],
            "devices":[]});
        doc.with_manifest(json!({"formatVersion":39,"tracks":[first, other],
            "master":{"devices":master}}))
            .unwrap()
    }

    /// Whether both songs sound the same, and what the damaged one says about its devices.
    fn check(
        &self,
        place: Place,
        kind: i32,
        damaged: &[u8],
        readable: &[u8],
    ) -> Result<(), String> {
        let render = |state| -> Result<_, String> {
            let doc = self.song(place, kind, state);
            let mut engine = Renderer::prepare(&doc, RATE).map_err(|error| error.to_string())?;
            let notices = engine.damaged_devices().to_vec();
            let frames = engine
                .render(FRAMES, 256)
                .map_err(|error| error.to_string())?
                .frames;
            Ok((frames, notices))
        };
        let (expected, quiet) = render(readable).expect("the equal song is valid");
        assert!(expected.iter().any(|frame| *frame != [0.0; 2]));
        assert_eq!(quiet, [] as [String; 0]);
        let (frames, notices) = render(damaged)?;
        if frames != expected {
            return Err("sounds unlike the values that Nota reads".into());
        }
        match notices.as_slice() {
            [notice] if notice.starts_with(label(place)) => Ok(()),
            notices => Err(format!("unexpected notices {notices:?}")),
        }
    }
}

fn label(place: Place) -> &'static str {
    match place {
        Place::Instrument | Place::Track => "Track 1 \"Drum bus\": ",
        Place::Master => "Master: ",
        _ => "Track 1 \"Drum bus\", chain 1 \"Snare\": ",
    }
}

fn effects() -> [(i32, Vec<Case>); 2] {
    [(20, chamber_cases()), (15, strata_cases())]
}

#[test]
fn every_damaged_instrument_plays_what_nota_reads_and_names_itself() {
    let bench = Bench::new();
    let mut wrong = Vec::new();
    let mut devices = 0;
    for registration in REGISTRATIONS.iter().filter(|r| r.kind != 1) {
        devices += 1;
        for (index, (name, damaged, readable)) in
            instrument_cases(registration.kind).into_iter().enumerate()
        {
            let places = [Place::Instrument, Place::InstrumentRack, Place::DrumRack];
            for place in places.into_iter().take(if index == 0 { 3 } else { 1 }) {
                if let Err(error) = bench.check(place, registration.kind, &damaged, &readable) {
                    wrong.push(format!("{} {place:?} {name}: {error}", registration.slug));
                }
            }
        }
    }
    assert_eq!(devices, 16);
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn damaged_recordings_lose_only_what_nota_loses_and_name_their_device() {
    let bench = Bench::new();
    let mut wrong = Vec::new();
    for (kind, cases) in effects() {
        for (name, damaged, readable) in cases {
            for place in [
                Place::Track,
                Place::Master,
                Place::EffectRack,
                Place::RackEffect,
            ] {
                if let Err(error) = bench.check(place, kind, &damaged, &readable) {
                    wrong.push(format!("{kind} {place:?} {name}: {error}"));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}
