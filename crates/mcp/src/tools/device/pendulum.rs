// SPDX-License-Identifier: AGPL-3.0-only
// PendulumModel and InstrumentTools adapted from Nota at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use ndms_instruments::{
    PendulumSnapshot, PendulumWall,
    units::{
        pendulum::{
            ATTACK, DECAY, DETUNE_CENTS, DIVISIONS, FREE_SECONDS, MOTIONS, NOTE_SECONDS,
            QUANTIZATIONS, RELEASE, VOICES, WAVES, ball_count,
        },
        selection,
    },
};
use ndms_transport::MeterMap;

use super::{
    Value,
    instrument::{Profile, rounded, seconds, value},
    json,
    twin::{NAMES, note_name},
};

const MODES: &[&str] = &[
    "Off",
    "Major",
    "Minor",
    "Dorian",
    "Mixolydian",
    "Minor penta",
];

const READ_GUIDE: &str = concat!(
    "Read a Nota Pendulum track (built-in instrument kind 8 — generative keys: hold a chord and 2-6 balls swing across ",
    "it; x = pitch, so each chord degree a ball crosses plays that note, weaving an arpeggio). Returns a one-line ",
    "summary of the patch, a guide to what each 0..1 parameter value means (ids for set_device_params raw id, or use ",
    "set_device_params), the sounding voices, the held chord (low to high), the last generated note, where the bar is ",
    "(0..1) and the live balls exactly as the audio thread swings them: phase, position 0 (low wall) .. 1 (high wall), ",
    "direction, the note it sits on, seconds to the wall ahead (-1 = stopped), its own rate (% of full speed, negative ",
    "= reverse) and whether it just fired. BarNotes lists the generated notes on the bar's 1/16 grid (Bar = this or ",
    "last).",
);
const GUIDE: &str = concat!(
    "All params are normalized 0..1 (set_device_params raw id). Hold a chord: the balls swing across it and every chord ",
    "degree a ball crosses plays that note — x = pitch (low … high), so the chord comes out as an evolving arpeggio.\n",
    "balls: 2 + round(v*4) → 2..6 balls (0, .25, .5, .75, 1). rate: 0.5 = stopped, above = forward, below = reverse; ",
    "speed (v-0.5)*200 %. sync: 0 free (freerate: 0.1 … 4 s per swing, exp) / 1 synced (division: 1/1 0 · 1/2 .25 · 1/4 ",
    ".5 · 1/8 .75 · 1/16 1 per swing). motion: Linear 0 · Pendulum .33 · Ease .67 · Bounce 1 (the swing curve — ",
    "pendulum dwells at the walls). spread: how far the balls' rates drift apart (ball n runs at rate × (1 + ",
    "spread·n·0.37)).\n",
    "quantize: Off 0 · 1/16 0.5 · 1/8 1 (notes wait for the grid). chordsort: 0 up (low degree = low note) / 1 down. ",
    "hold: 1 latches the chord after release. firstnote: 1 restarts the swing when a new chord starts. reset: write 1 ",
    "to restart every ball (self-clears).\n",
    "wave: Keys 0 · Glass .25 · Saw .5 · Sqr .75 · Bell 1. tone: low-pass 300 Hz … 12 kHz (exp). bright: upper ",
    "partials. fm: phase modulation depth. attack 1 ms … 1 s, decay 10 ms … 2 s (to a 62 % sustain), release 20 ms … 3 ",
    "s, notelen 50 ms … 1.5 s gate (all exp). volume: output level.\n",
    "detune: chorus partner ±0 … 14 cents. panspread: balls fan across the stereo field by position. humanize: level / ",
    "pitch jitter.\n",
    "root: C 0 … B 1 in 1/11 steps. scalemode: Off 0 · Major .2 · Minor .4 · Dorian .6 · Mixolydian .8 · Minor penta 1 ",
    "(snaps generated notes).",
);

const READOUTS: &[(&str, &str)] = &[
    ("summary", "string"),
    ("guide", "string"),
    ("activeVoices", "integer"),
    ("maxVoices", "integer"),
    ("heldChord", "string[]"),
    ("lastNote", "string"),
    ("barPosition", "number"),
    ("stepsPerBar", "integer"),
    ("swingSeconds", "number"),
    ("transportRolling", "boolean"),
    ("live", "boolean"),
    ("balls", "object[]"),
    ("barNotes", "object[]"),
];

pub(super) fn profile() -> Value {
    Profile::Pendulum.info(READ_GUIDE, None, json!([]), READOUTS, json!([]))
}

fn summary(get: impl Fn(&str) -> f64, count: usize) -> String {
    let select =
        |id: &str, names: &'static [&'static str]| names[selection(get(id) as f32, names.len())];
    let percent = |v: f64| format!("{} %", (v * 100.).round());
    let mut parts = vec![format!("{count} balls")];
    parts.push(if get("sync") >= 0.5 {
        format!("sync {}", select("division", DIVISIONS))
    } else {
        format!("free {}", seconds(FREE_SECONDS.display(get("freerate"))))
    });
    parts.push(select("motion", MOTIONS).to_ascii_lowercase());
    let rate = (get("rate") - 0.5) * 2.;
    parts.push(if rate.abs() < 0.005 {
        "rate stopped".into()
    } else if rate < 0. {
        format!("rate -{} (reverse)", percent(-rate))
    } else {
        format!("rate +{}", percent(rate))
    });
    if get("spread") as f32 > 0.005 {
        parts.push(format!("spread {}", percent(get("spread"))));
    }
    parts.push(
        if get("chordsort") >= 0.5 {
            "sort down"
        } else {
            "sort up"
        }
        .into(),
    );
    parts.push(format!("quantize {}", select("quantize", QUANTIZATIONS)));
    if get("hold") >= 0.5 {
        parts.push("hold".into());
    }
    if get("firstnote") >= 0.5 {
        parts.push("restart on first note".into());
    }
    let tone = get("tone") as f32;
    let word = if tone < 0.34 {
        "dark"
    } else if tone < 0.67 {
        "warm"
    } else {
        "bright"
    };
    let wave = select("wave", WAVES).to_ascii_lowercase();
    let mut voice = vec![
        format!("{wave} {word}"),
        format!("bright {}", percent(get("bright"))),
    ];
    if get("fm") as f32 > 0.005 {
        voice.push(format!("fm {}", percent(get("fm"))));
    }
    voice.push(format!(
        "env {} / {} / {}, note {}",
        seconds(ATTACK.display(get("attack"))),
        seconds(DECAY.display(get("decay"))),
        seconds(RELEASE.display(get("release"))),
        seconds(NOTE_SECONDS.display(get("notelen")))
    ));
    voice.push(format!(
        "detune {} c",
        (get("detune") * DETUNE_CENTS).round()
    ));
    voice.push(format!("pan {}", percent(get("panspread"))));
    if get("humanize") as f32 > 0.005 {
        voice.push(format!("humanize {}", percent(get("humanize"))));
    }
    let mode = select("scalemode", MODES);
    if mode != "Off" {
        voice.push(format!(
            "scale {} {}",
            select("root", &NAMES),
            mode.to_ascii_lowercase()
        ));
    }
    voice.push(format!("vol {}", percent(get("volume"))));
    format!("{} → {}", parts.join(" · "), voice.join(" · "))
}

pub(super) struct Live<'a> {
    pub snapshot: &'a PendulumSnapshot,
    pub meter: &'a MeterMap,
    pub voices: usize,
    pub playing: bool,
}

fn pitch(note: Option<i16>) -> String {
    note.and_then(|n| u8::try_from(n).ok())
        .map_or_else(|| "—".into(), note_name)
}

fn ball(index: usize, snapshot: Option<&PendulumSnapshot>) -> Value {
    // An empty managed Snapshot has zero-initialized ball and step structs, including pitch 0.
    let Some(snapshot) = snapshot else {
        return json!({"index":index,"phase":0.,"position":0.,"direction":"still","note":"C-1",
            "secondsToWall":0.,"ratePercent":0.,"justFired":true});
    };
    let ball = snapshot.balls[index];
    let (direction, seconds) = match ball.next_wall {
        Some((PendulumWall::Low, s)) => ("down", s),
        Some((PendulumWall::High, s)) => ("up", s),
        None => ("still", -1.),
    };
    json!({"index":index,"phase":rounded(ball.phase.into(),1e3),
        "position":rounded(ball.position.into(),1e3),"direction":direction,"note":pitch(ball.pitch),
        "secondsToWall":rounded(seconds.into(),1e3),
        "ratePercent":rounded(f64::from(ball.signed_rate)*100.,10.),
        "justFired":ball.pitch.is_some_and(|n|n>=0)&&f64::from(snapshot.since_note[index])<0.16})
}

fn bar(live: Option<&Live<'_>>) -> (f64, usize, Vec<Value>) {
    let Some(Live {
        snapshot, meter, ..
    }) = live
    else {
        let notes = (0..16)
            .map(|step| json!({"step":step,"note":"C-1","bar":"this"}))
            .collect();
        return (0., 16, notes);
    };
    let bar = meter.bar_at_beat(snapshot.beat);
    let start = meter.beat_at_bar(bar);
    let previous = meter.beat_at_bar(bar.saturating_sub(1));
    let width = meter.beat_at_bar(bar.saturating_add(1)) - start;
    let count = (width * 4.).round().clamp(1., 32.) as usize;
    let position = ((snapshot.beat - start) / width).clamp(0., 1.) as f32;
    let notes = (0..count)
        .filter_map(|step| {
            let fraction = step as f64 / count as f64;
            let note = |beat| snapshot.generated_at(beat).filter(|n| *n >= 0);
            // A cell keeps last bar's pitch until the current bar overwrites it.
            let (n, age) = if let Some(n) = note(start + width * fraction) {
                (n, "this")
            } else if bar > 0 {
                (note(previous + (start - previous) * fraction)?, "last")
            } else {
                return None;
            };
            Some(json!({"step":step, "note":pitch(Some(n)), "bar":age}))
        })
        .collect();
    (rounded(position.into(), 1e3), count, notes)
}

pub(super) fn readouts(parameters: &[Value], live: Option<Live<'_>>) -> Value {
    let get = |id: &str| value(parameters, id);
    let count = ball_count(get("balls") as f32);
    let snapshot = live.as_ref().map(|l| l.snapshot);
    let held = snapshot.map_or(&[][..], |s| &s.held[..s.held_count]);
    let held: Vec<_> = held.iter().copied().map(note_name).collect();
    let balls: Vec<_> = (0..count).map(|i| ball(i, snapshot)).collect();
    let (position, steps, notes) = bar(live.as_ref());
    json!({
        "summary":summary(get,count), "guide":GUIDE, "activeVoices":live.as_ref().map_or(0,|l|l.voices),
        "maxVoices":VOICES, "heldChord":held, "lastNote":pitch(snapshot.and_then(|s|s.last_pitch)),
        "barPosition":position,"stepsPerBar":steps,"swingSeconds":snapshot.map_or(0.,|s|rounded(s.swing_seconds.into(),1e3)),
        "transportRolling":live.as_ref().is_some_and(|l|l.playing), "live":live.is_some(),
        "balls":balls,"barNotes":notes
    })
}

#[test]
fn f2204_pendulum_reads_reverse_motion_then_the_previous_bar_from_the_instrument() {
    use ndms_engine::{LiveMidiKind, MidiWireEvent};
    use ndms_instruments::{Instrument, PENDULUM_SCOPE_VALUES};
    use ndms_transport::MeterMarker;
    let params = super::instrument_raw(8, &[]).unwrap();
    let mut synth = Instrument::prepare(
        &ndms_project::ProjectDocument::new(),
        &json!({"type":1,"instrument":{"kind":8}}),
        48000,
    )
    .unwrap();
    let scope = synth.observe_synth_scope().unwrap();
    let meter = MeterMap::new(&[MeterMarker::new(0, 3, 4)]).unwrap();
    let read = |synth: &Instrument| {
        let mut data = [0.; PENDULUM_SCOPE_VALUES];
        let n = scope.read(&mut data);
        let snapshot = PendulumSnapshot::read(&data[..n]).unwrap();
        readouts(
            &params,
            Some(Live {
                snapshot: &snapshot,
                meter: &meter,
                voices: synth.active_voices().unwrap(),
                playing: true,
            }),
        )
    };
    synth.set_transport(2.5, 12000., true);
    synth.set_automated_parameter(1, 0.25);
    synth.set_automated_parameter(6, 0.);
    let mut frames = [[0.; 2]; 4800];
    synth.process(
        &mut frames,
        &[MidiWireEvent {
            track: 0,
            role: 0,
            frame_offset: 0,
            channel: 0,
            kind: LiveMidiKind::NoteOn {
                note_id: 1,
                pitch: 61,
                velocity: 0.8,
            },
        }],
    );
    let live = read(&synth);
    assert_eq!(live["live"], true);
    assert_eq!(live["transportRolling"], true);
    assert_eq!(live["lastNote"], "C#4");
    assert_eq!(live["heldChord"], json!(["C#4"]));
    assert_eq!(live["activeVoices"], 4);
    assert_eq!(live["swingSeconds"], 0.5);
    assert_eq!(live["stepsPerBar"], 12);
    assert_eq!(live["barPosition"], 0.967);
    assert_eq!(
        live["balls"][0],
        json!({"index":0,"phase":0.8,"position":0.345,
        "note":"C#4","direction":"up","ratePercent":-50.,"secondsToWall":0.15,"justFired":true})
    );
    assert_eq!(
        live["barNotes"],
        json!([{"step":10,"note":"C#4","bar":"this"}])
    );
    synth.set_transport(3., 12000., true);
    synth.set_automated_parameter(1, 0.5);
    synth.process(&mut frames, &[]);
    let still = read(&synth);
    assert_eq!(still["balls"][0]["direction"], "still");
    assert_eq!(still["balls"][0]["secondsToWall"], -1.);
    assert_eq!(still["balls"][0]["justFired"], false);
    assert_eq!(
        still["barNotes"],
        json!([{"step":10,"note":"C#4","bar":"last"}])
    );
}
