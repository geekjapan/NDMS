// SPDX-License-Identifier: AGPL-3.0-only

//! PCM rendered by Nota at ea4778c2 with multiply-adds contracted inside each statement. The song
//! holds one clip and one device, and Nota renders it in calls of 8192 frames.
//! The clip has gaps that are long enough to put every device to sleep.

use std::path::Path;

use ndms_engine::{EffectId, InsertContinuation, NodeId, Renderer};
use ndms_media::Audio;
use ndms_project::ProjectDocument;
use ndms_racks::{Chain, Child, MacroMapping, RackKind, RackState};
use serde_json::{Value, json};

type Frame = [f32; 2];
type Expected = &'static [(usize, Frame)];
type Changed = &'static [(usize, f32)];

const RATE: u32 = 48_000;
const CALL: usize = 8192;
const TOLERANCE: f32 = 2e-6;

struct Pin {
    name: &'static str,
    kind: u32,
    params: Changed,
    lanes: &'static [(usize, &'static [(f64, f64)])],
    expected: Expected,
}

fn clip(frames: usize) -> Vec<Frame> {
    let sample = |i: usize, step, range| ((i * step % range) as f32 - (range / 2) as f32) / 256.0;
    (0..frames)
        .map(|i| match i {
            300..5000 | 51_000..53_000 | 60_123..60_200 | 75_001..98_304 => {
                [sample(i, 17, 113), sample(i, 13, 97)]
            }
            _ => [0.0; 2],
        })
        .collect()
}

fn device_params(kind: u32, changed: &[(usize, f32)]) -> Vec<f32> {
    let mut params: Vec<_> = ndms_effects::builtin_parameters(kind)
        .unwrap()
        .iter()
        .map(|parameter| parameter.default)
        .collect();
    for &(index, value) in changed {
        params[index] = value;
    }
    params
}

/// Render the calls up to the frame `last` of a song that may hold the clip.
fn play(project: &Value, rate: u32, last: usize, span: usize) -> Vec<Frame> {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("samples")).unwrap();
    play_in(dir.path(), project, rate, last, span)
}

fn play_in(dir: &Path, project: &Value, rate: u32, last: usize, span: usize) -> Vec<Frame> {
    Audio {
        sample_rate: RATE,
        frames: clip(98_304),
    }
    .write_wav(&dir.join("samples/clip.wav"))
    .unwrap();
    std::fs::write(dir.join("project.json"), project.to_string()).unwrap();
    let doc = ProjectDocument::open(dir).unwrap();
    Renderer::prepare(&doc, rate)
        .unwrap()
        .render((last + 1).next_multiple_of(CALL), span)
        .unwrap()
        .frames
}

fn render(pin: &Pin, span: usize) -> Vec<Frame> {
    let params = device_params(pin.kind, pin.params);
    let lanes: Vec<_> = pin
        .lanes
        .iter()
        .map(|(index, points)| {
            let points: Vec<_> = points
                .iter()
                .map(|(beat, value)| json!({"beat":beat, "value":value, "curve":0}))
                .collect();
            json!({"target":2, "deviceIndex":0, "paramIndex":index, "points":points})
        })
        .collect();
    let project = json!({
        "formatVersion":39, "mixer":{"panLaw":"balance"}, "transport":{"bpm":120}, "master":{},
        "tracks":[{
            "type":0, "volume":1, "pan":0,
            "audioClips":[{"sample":"samples/clip.wav", "lengthFrames":98_304}],
            "devices":[{"builtinKind":pin.kind, "params":params}],
            "automation":lanes
        }]
    });
    play(&project, RATE, pin.expected.last().unwrap().0, span)
}

fn wrong_frames(name: &str, expected: &[(usize, Frame)], pcm: Vec<Frame>) -> Vec<String> {
    expected
        .iter()
        .filter_map(|&(frame, expected)| {
            let actual = pcm[frame];
            let off = (0..2).any(|c| {
                !actual[c].is_finite()
                    || !expected[c].is_finite()
                    || (actual[c] - expected[c]).abs() > TOLERANCE
            });
            off.then(|| format!("{name}, frame {frame}: {actual:?} != {expected:?}"))
        })
        .collect()
}

/// Reports every wrong device at once.
fn assert_pins(pins: &[Pin]) {
    let wrong: Vec<_> = std::thread::scope(|scope| {
        let renders: Vec<_> = pins
            .iter()
            .map(|pin| scope.spawn(move || (pin, render(pin, CALL))))
            .collect();
        renders
            .into_iter()
            .map(|render| render.join().unwrap())
            .flat_map(|(pin, pcm)| wrong_frames(pin.name, pin.expected, pcm))
            .collect()
    });
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

// EqDsp.cpp 134-136 and 170 use approximated exponentials. EqFilterBank.cpp 433-443 restarts
// the solo filter when the soloed band changes.
#[test]
fn eq_matches_nota_pcm() {
    assert_pins(&[
        Pin {
            name: "EQ bands",
            kind: 0,
            params: &[
                (0, 0.2835998),
                (1, 0.7765167),
                (2, 15899.121),
                (3, -22.160_036),
                (7, 19452.757),
                (10, 0.4195248),
                (11, 6.217193),
                (12, 18792.756),
                (13, 12.379528),
                (17, 19442.39),
                (18, -16.005213),
                (23, 27.675347),
                (24, 26.781392),
                (26, 5.90262),
                (27, 5241.975),
                (30, 0.090456545),
                (31, 1.0347345),
                (34, 10.062708),
                (35, 0.9846241),
                (37, 13_940.964),
                (38, -13.081_531),
                (39, 26.586716),
                (42, 1.0),
                (44, 2.0),
                (46, 1.0),
                (47, 2.0),
                (49, 2.0),
                (52, 1.0),
                (54, 2.0),
                (56, 42.919803),
                (58, 0.51260966),
            ],
            lanes: &[],
            expected: &[
                (1757, [-0.21675006, 0.00802582]),
                (6175, [7.663237e-06, 7.663238e-06]),
                (51060, [0.16516007, -0.010414382]),
            ],
        },
        Pin {
            name: "EQ solo change",
            kind: 0,
            params: &[
                (72, 8.0),
                (15, 1.0),
                (16, 2.0),
                (20, 1.0),
                (25, 1.0),
                (35, 1.0),
                (0, 1.0),
            ],
            lanes: &[(72, &[(0.0, 8.0), (0.072625, 8.0), (0.072625, 1.0)])],
            expected: &[
                (2014, [0.15247634, 0.11162221]),
                (2697, [0.0756722, -0.010473992]),
                (3380, [-0.00030540486, 0.13047092]),
            ],
        },
        Pin {
            name: "EQ solo change at 18 dB per octave",
            kind: 0,
            params: &[
                (72, 5.0),
                (15, 1.0),
                (16, 2.0),
                (20, 1.0),
                (25, 1.0),
                (35, 1.0),
                (0, 1.0),
            ],
            lanes: &[(72, &[(0.0, 5.0), (0.072625, 5.0), (0.072625, 6.0)])],
            expected: &[
                (1743, [-0.026040072, 0.008400023]),
                (2441, [-0.087213084, -0.08487182]),
                (3139, [-0.087213084, 0.054098345]),
            ],
        },
    ]);
}

// Amp.cpp 60-190. Nota runs the whole call that wakes the device, silence included.
#[test]
fn amp_matches_nota_pcm() {
    assert_pins(&[
        Pin {
            name: "Amp waking with Auto Comp",
            kind: 6,
            params: &[
                (0, 6.0),
                (7, 0.65935916),
                (8, 0.66007),
                (10, 2.0),
                (11, 0.4087196),
                (12, 0.123823225),
                (13, 0.38948196),
                (14, 0.93641824),
                (16, 0.8144003),
                (19, 0.26369673),
                (20, 0.9891307),
                (21, 0.1259368),
            ],
            lanes: &[],
            expected: &[
                (1619, [-0.028211141, 0.071159735]),
                (2914, [-0.035174713, -0.013590354]),
                (4591, [-0.023063028, -0.032893356]),
            ],
        },
        Pin {
            name: "Amp oversampling",
            kind: 6,
            params: &[],
            lanes: &[(
                13,
                &[
                    (0.0, 0.3),
                    (0.030958333333333334, 0.3),
                    (0.030958333333333334, 0.8),
                ],
            )],
            expected: &[
                (1127, [-0.17296769, 0.1650619]),
                (2826, [0.15196963, 0.09919489]),
                (4456, [-0.18176654, 0.034410026]),
            ],
        },
    ]);
}

// Oversampler.cpp holds the half-band coefficients.
#[test]
fn vintage_matches_nota_pcm() {
    assert_pins(&[Pin {
        name: "Vintage",
        kind: 8,
        params: &[
            (1, 0.9790564),
            (5, 0.8098379),
            (8, 0.8060658),
            (9, 0.9699455),
            (10, 0.8552981),
            (15, 0.14135683),
            (16, 0.7113119),
            (17, 0.5234191),
            (20, 0.8541958),
            (21, 0.67550296),
            (23, 0.93124247),
        ],
        lanes: &[],
        expected: &[
            (1566, [0.19554678, 0.07855963]),
            (2673, [0.1494829, -0.1278384]),
            (4335, [-0.07888147, -0.08591671]),
        ],
    }]);
}

// Crush.h 121 and Crush.cpp 146-230. The hold does not advance while the device sleeps.
#[test]
fn crush_matches_nota_pcm() {
    assert_pins(&[
        Pin {
            name: "Crush bits",
            kind: 12,
            params: &[
                (0, 0.38501024),
                (1, 0.3628009),
                (2, 0.3703091),
                (4, 0.22178328),
                (6, 0.2701547),
                (8, 0.52507955),
                (9, 0.9894414),
                (10, 0.56044245),
                (11, 0.9383209),
            ],
            lanes: &[],
            expected: &[
                (2879, [-0.3853472, -0.22600107]),
                (3864, [0.3180166, -0.02102627]),
                (4581, [-0.35575363, 0.49025828]),
            ],
        },
        Pin {
            name: "Crush waking",
            kind: 12,
            params: &[(3, 0.0)],
            lanes: &[],
            expected: &[
                (1281, [0.089026205, 0.024421254]),
                (5698, [0.0, 0.0]),
                (51439, [0.14341682, -0.022059914]),
            ],
        },
        Pin {
            name: "Crush waking with anti-aliasing",
            kind: 12,
            params: &[(3, 0.0), (8, 1.0), (12, 1.0), (7, 0.6)],
            lanes: &[],
            expected: &[
                (326, [-0.058976647, 0.018773189]),
                (4745, [0.045930866, 0.04701511]),
                (52688, [-0.0010157654, -0.021445967]),
            ],
        },
    ]);
}

// ChamberAlgo.cpp 95-260 and ChamberIrSynth.cpp 73-130.
#[test]
fn chamber_matches_nota_pcm() {
    assert_pins(&[Pin {
        name: "Chamber Vintage",
        kind: 20,
        params: &[],
        lanes: &[(
            26,
            &[
                (0.0, 0.3),
                (0.030958333333333334, 0.3),
                (0.030958333333333334, 0.8),
            ],
        )],
        expected: &[
            (32730, [0.0015691703, -0.002660926]),
            (41298, [-0.0010446478, -0.0010147772]),
            (52801, [0.0021634498, -0.0097432565]),
        ],
    }]);
}

// Shifter.cpp and ShifterPitchEngine.h. The grain phase adds up rounding, so the order of its products is audible.
#[test]
fn shifter_matches_nota_pcm() {
    assert_pins(&[
        Pin {
            name: "Shifter LFO amount",
            kind: 30,
            params: &[],
            lanes: &[(
                17,
                &[
                    (0.0, 0.3),
                    (0.030958333333333334, 0.3),
                    (0.030958333333333334, 0.8),
                ],
            )],
            expected: &[
                (1464, [0.0, -0.05185246]),
                (2324, [0.043385312, -0.025221283]),
                (6330, [-0.10644315, -0.009799055]),
            ],
        },
        Pin {
            name: "Shifter",
            kind: 30,
            params: &[
                (0, 0.12332076),
                (1, 0.39728874),
                (2, 0.0778417),
                (4, 0.07553029),
                (6, 0.41298896),
                (9, 0.79827124),
                (11, 0.65723425),
                (12, 0.7911225),
                (13, 0.24840939),
                (14, 0.995628),
                (15, 0.6592192),
                (16, 0.09429842),
                (18, 0.93195087),
                (19, 0.1077894),
                (22, 0.8566868),
                (24, 0.41869372),
                (25, 0.83426577),
                (30, 0.084507585),
                (33, 0.70691144),
                (34, 0.2238689),
            ],
            lanes: &[],
            expected: &[
                (2131, [-0.07089509, 0.11475684]),
                (2828, [-0.11508927, -0.057221375]),
                (3533, [-0.09575432, 0.06916638]),
            ],
        },
    ]);
}

// RenderMidiAndSynth.cpp 126-153 truncates `clip start * spb + beat * spb` as it is. These
// thirds of a beat compute to just under samples 124800, 249600 and 259200.
#[test]
fn clip_notes_start_on_the_frames_of_nota() {
    let track = |start: f64, notes: serde_json::Value| {
        json!({
            "type":1, "volume":1, "pan":0, "instrument":{"kind":0},
            "midiClips":[{"startBeat":start, "lengthBeats":12, "notes":notes}]
        })
    };
    let project = json!({
        "formatVersion":39, "mixer":{"panLaw":"balance"}, "transport":{"bpm":100}, "master":{},
        "tracks":[
            track(0.0, json!([
                {"pitch":57, "start":13.0 / 3.0, "length":0.25, "velocity":0.8},
                {"pitch":61, "start":26.0 / 3.0, "length":0.2, "velocity":0.7},
            ])),
            track(1.0 / 3.0, json!([
                {"pitch":66, "start":26.0 / 3.0, "length":0.25, "velocity":0.75},
            ])),
        ]
    });
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("project.json"), project.to_string()).unwrap();
    let doc = ProjectDocument::open(dir.path()).unwrap();
    for call in [512, CALL] {
        let frames = Renderer::prepare(&doc, RATE)
            .unwrap()
            .render(270_336, call)
            .unwrap()
            .frames;
        assert_eq!(frames[124_798], [0.0; 2]);
        for (at, expected) in [
            (124_799, -9.745_539e-6),
            (124_800, -9.148_078e-5),
            (124_801, -3.281_734e-4),
            (124_900, -0.012_083_006),
            (131_000, -0.013_912_498),
            (249_700, 0.003_323_439_3),
            (252_000, 0.030_146_537),
            (255_300, 0.035_664_514),
            (259_300, 0.027_726_24),
            (266_500, -0.020_634_318),
        ] {
            for actual in frames[at] {
                let error = (actual - expected).abs();
                assert!(
                    error < TOLERANCE,
                    "call {call}, frame {at}: {actual} vs {expected}"
                );
            }
        }
    }
}

struct Song {
    name: &'static str,
    rate: u32,
    meter: bool,
    device: Option<(u32, &'static [(usize, f32)])>,
    midi_effect: Option<usize>,
    expected: Expected,
}

/// The clip through a device, or notes through a MIDI effect, while the tempo rises.
fn tempo_song(song: &Song) -> Value {
    let track = if let Some((kind, params)) = song.device {
        json!({
            "type":0, "volume":1, "pan":0,
            "audioClips":[{"sample":"samples/clip.wav", "lengthFrames":98_304}],
            "devices":[{"builtinKind":kind, "params":device_params(kind, params)}]
        })
    } else {
        let kind = song.midi_effect.unwrap();
        let effect = ndms_midi_effects::MidiEffectKind::ALL[kind];
        let params: Vec<_> = (0..effect.param_count())
            .map(|index| effect.param(index).unwrap().default)
            .collect();
        let notes: Vec<_> = [
            (60, 0.0, 0.9, 1.0),
            (64, 0.0, 1.3, 0.5),
            (67, 0.31, 0.5, 0.75),
            (72, 1.0, 0.25, 1.0),
            (71, 1.37, 0.4, 0.25),
            (59, 2.0, 1.4, 0.5),
        ]
        .map(|(pitch, start, length, velocity)| {
            json!({"pitch":pitch, "start":start, "length":length, "velocity":velocity})
        })
        .into();
        json!({
            "type":1, "volume":1, "pan":0, "instrument":{"kind":0},
            "midiEffects":[{"kind":kind, "params":params}],
            "midiClips":[{"startBeat":0, "lengthBeats":4, "notes":notes}]
        })
    };
    let meters = if song.meter {
        json!([
            {"bar":0, "numerator":3, "denominator":8},
            {"bar":1, "numerator":5, "denominator":8}
        ])
    } else {
        json!([])
    };
    json!({
        "formatVersion":39, "mixer":{"panLaw":"balance"},
        "transport":{"bpm":120, "meterMarkers":meters},
        "master":{"automation":[{"target":6, "points":[
            {"beat":0, "value":90, "curve":0}, {"beat":3, "value":180, "curve":0}
        ]}]},
        "tracks":[track]
    })
}

// Nota plays a tempo lane from the table of TempoMap.h. It gives a device the tempo and the beat
// of its call, and the beats of the bar under a meter marker (Transport.h, RenderBlockLoop.cpp).
#[test]
fn devices_follow_the_tempo_map_of_nota() {
    let songs = [
        Song {
            name: "Beat Repeat with meter markers",
            rate: 48000,
            meter: true,
            device: Some((11, &[])),
            midi_effect: None,
            expected: &[
                (432, [0.15467961, 0.107723296]),
                (64353, [-0.15191747, -0.008286407]),
                (79419, [0.15467961, 0.077339806]),
            ],
        },
        Song {
            name: "Synced Delay",
            rate: 48000,
            meter: false,
            device: Some((3, &[(0, 1.0)])),
            midi_effect: None,
            expected: &[
                (432, [0.108276695, 0.07540698]),
                (15995, [-0.044037726, -0.036510367]),
                (27296, [-0.016650693, -0.0002028265]),
                (51056, [0.108276695, 0.0116010755]),
                (68179, [-0.05850939, -0.0035853358]),
                (83055, [-0.11993484, -0.081732705]),
            ],
        },
        Song {
            name: "Synced Phaser",
            rate: 48000,
            meter: false,
            device: Some((23, &[(6, 1.0)])),
            midi_effect: None,
            expected: &[
                (4467, [-0.23497118, -0.015557845]),
                (9007, [3.0780218e-06, 2.382445e-05]),
                (52093, [-0.21361983, -0.020653691]),
                (60261, [-0.10809856, 0.007884708]),
                (81361, [-0.22929156, -0.044805072]),
            ],
        },
        Song {
            name: "Synced Flanger",
            rate: 48000,
            meter: false,
            device: Some((24, &[(6, 1.0)])),
            midi_effect: None,
            expected: &[
                (459, [-0.21856304, -0.02086771]),
                (52997, [-0.22392656, 0.08030614]),
                (60200, [0.02847119, -0.055727582]),
                (77990, [-0.22701903, -0.014912242]),
            ],
        },
        Song {
            name: "Synced Auto Pan",
            rate: 48000,
            meter: false,
            device: Some((9, &[(1, 1.0), (6, 1.0)])),
            midi_effect: None,
            expected: &[
                (3842, [-0.15466951, 6.9129287e-06]),
                (51395, [0.15465118, 2.449645e-05]),
                (76594, [0.1546383, -2.2906737e-05]),
            ],
        },
        Song {
            name: "Shifter LFO",
            rate: 48000,
            meter: false,
            device: Some((30, &[(17, 0.6)])),
            midi_effect: None,
            expected: &[
                (3358, [0.19741037, 0.08173201]),
                (52633, [-0.11915693, -0.010422861]),
                (61272, [-0.10314396, 0.015669676]),
                (98161, [-0.17414089, -0.012484295]),
            ],
        },
        Song {
            name: "Chamber with a synced pre-delay",
            rate: 48000,
            meter: false,
            device: Some((20, &[(12, 1.0), (21, 1.0)])),
            midi_effect: None,
            expected: &[
                (432, [0.14437802, 0.100548975]),
                (12674, [0.04724027, 0.0018438714]),
                (28475, [0.01319384, -0.0035794245]),
                (52977, [0.13287754, -0.11057386]),
                (62440, [0.03260884, 0.00033546428]),
                (96934, [0.18767932, -0.07786464]),
            ],
        },
        Song {
            name: "Synced Delay at 96 kHz",
            rate: 96000,
            meter: false,
            device: Some((3, &[(0, 1.0)])),
            midi_effect: None,
            expected: &[
                (638, [0.108276695, 0.048337813]),
                (9000, [0.108276695, -0.07540698]),
                (32758, [-0.04524832, 0.027004465]),
                (52446, [0.015186978, 0.0]),
                (73984, [-0.00045822604, 0.00032194873]),
                (78303, [0.0057065957, -0.0022409742]),
            ],
        },
        Song {
            name: "Synced Phaser at 44.1 kHz",
            rate: 44100,
            meter: false,
            device: Some((23, &[(6, 1.0)])),
            midi_effect: None,
            expected: &[
                (4227, [-0.2101697, -0.015474601]),
                (9027, [-3.3390313e-07, -1.7900177e-06]),
                (51035, [-4.401559e-06, 2.5382272e-09]),
                (71410, [-0.19777551, 0.02354209]),
                (84742, [-0.19861586, 0.11960244]),
            ],
        },
        Song {
            name: "Arp",
            rate: 48000,
            meter: false,
            device: None,
            midi_effect: Some(0),
            expected: &[
                (2752, [0.049928777, 0.049928777]),
                (14866, [0.043701466, 0.043701466]),
                (33504, [0.05781693, 0.05781693]),
                (52149, [0.025128482, 0.025128482]),
                (62572, [0.026553467, 0.026553467]),
            ],
        },
        Song {
            name: "Note Length",
            rate: 48000,
            meter: false,
            device: None,
            midi_effect: Some(3),
            expected: &[
                (4952, [0.091389894, 0.091389894]),
                (9904, [0.11069963, 0.11069963]),
                (27709, [0.07227116, 0.07227116]),
                (52149, [0.0314106, 0.0314106]),
            ],
        },
    ];
    let wrong: Vec<_> = std::thread::scope(|scope| {
        songs
            .each_ref()
            .map(|song| {
                scope.spawn(move || {
                    let last = song.expected.last().unwrap().0;
                    (song, play(&tempo_song(song), song.rate, last, CALL))
                })
            })
            .map(|render| render.join().unwrap())
            .into_iter()
            .flat_map(|(song, pcm)| wrong_frames(song.name, song.expected, pcm))
            .collect()
    });
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

// Nota refuses a lane only on the settings of `isLatencyConfigurationParam` (Device.h 107-119).
// The look-ahead of a device follows its lane while the song keeps the prepared compensation
// (Compressor.cpp 76-78, Ceiling.cpp 88-92, AutoGain.cpp 199-201, EngineDeviceParams.cpp 126-138).
#[test]
fn look_ahead_lanes_match_nota_pcm() {
    assert_pins(&[
        Pin {
            name: "Compressor look-ahead",
            kind: 1,
            params: &[(0, -3e+01), (1, 6.0)],
            lanes: &[(
                7,
                &[
                    (0.0, 0.0),
                    (0.030958333333333334, 0.0),
                    (0.030958333333333334, 5.0),
                    (0.4059583333333333, 5.0),
                    (0.4059583333333333, 2.0),
                ],
            )],
            expected: &[
                (745, [0.11256605, 0.037522018]),
                (2247, [0.055621337, 0.052284054]),
                (3756, [0.051005866, -0.026483817]),
            ],
        },
        Pin {
            name: "Ceiling look-ahead",
            kind: 14,
            params: &[(0, -9.0), (1, 6.0)],
            lanes: &[(
                5,
                &[
                    (0.0, 3.0),
                    (0.030958333333333334, 3.0),
                    (0.030958333333333334, 9.0),
                    (0.4059583333333333, 9.0),
                    (0.4059583333333333, 0.0),
                ],
            )],
            expected: &[
                (2140, [0.13300891, 0.10231454]),
                (3642, [0.14394303, -0.083966754]),
                (5143, [0.09452528, -0.042011235]),
            ],
        },
        Pin {
            name: "Ceiling true peak",
            kind: 14,
            params: &[(0, -9.0), (1, 6.0)],
            lanes: &[(
                7,
                &[
                    (0.0, 0.0),
                    (0.030958333333333334, 0.0),
                    (0.030958333333333334, 1.0),
                    (0.4059583333333333, 1.0),
                    (0.4059583333333333, 0.0),
                ],
            )],
            expected: &[
                (2065, [-0.13918838, -0.009942027]),
                (3607, [0.15714692, -0.10571701]),
                (5116, [-0.18218747, -0.045546867]),
            ],
        },
        Pin {
            name: "Level safe",
            kind: 18,
            params: &[(7, 0.0)],
            lanes: &[(
                7,
                &[
                    (0.0, 0.0),
                    (0.030958333333333334, 0.0),
                    (0.030958333333333334, 1.0),
                    (0.4059583333333333, 1.0),
                    (0.4059583333333333, 0.0),
                ],
            )],
            expected: &[
                (1708, [-0.035907764, -0.102199025]),
                (3215, [-0.124296114, -0.110485435]),
                (4722, [0.09943689, -0.11877184]),
            ],
        },
        Pin {
            name: "Level response",
            kind: 18,
            params: &[(7, 1.0)],
            lanes: &[(
                4,
                &[
                    (0.0, 0.0),
                    (0.030958333333333334, 0.0),
                    (0.030958333333333334, 1.0),
                    (0.4059583333333333, 1.0),
                    (0.4059583333333333, 0.0),
                ],
            )],
            expected: &[
                (560, [0.15467961, 0.0690534]),
                (2061, [-0.0027621358, -0.019334951]),
                (3562, [-0.060766988, 0.024859222]),
            ],
        },
    ]);
}

// EqDsp.cpp 254-307 designs the linear-phase kernel once per call and fades to it.
#[test]
fn linear_phase_eq_lanes_match_nota_pcm() {
    assert_pins(&[
        Pin {
            name: "linear EQ frequency",
            kind: 0,
            params: &[
                (64, 2.0),
                (15, 1.0),
                (16, 2.0),
                (17, 9e+02),
                (18, 9.0),
                (30, 1.0),
                (31, 2.0),
                (32, 4e+03),
                (33, -9.0),
                (65, 1.0),
            ],
            lanes: &[(
                17,
                &[
                    (0.0, 9e+02),
                    (0.030958333333333334, 9e+02),
                    (0.030958333333333334, 3e+03),
                    (0.4059583333333333, 3e+03),
                    (0.4059583333333333, 2e+02),
                ],
            )],
            expected: &[
                (1391, [-0.06906476, -0.06843966]),
                (4301, [-0.1424149, -0.068439715]),
                (6017, [-0.090156786, -0.07498482]),
            ],
        },
        Pin {
            name: "linear EQ moving frequency",
            kind: 0,
            params: &[
                (64, 2.0),
                (15, 1.0),
                (16, 2.0),
                (17, 9e+02),
                (18, 9.0),
                (30, 1.0),
                (31, 2.0),
                (32, 4e+03),
                (33, -9.0),
                (65, 1.0),
            ],
            lanes: &[(17, &[(0.0, 2e+02), (3.75, 8e+03)])],
            expected: &[
                (1342, [0.044626944, 0.0042836424]),
                (2864, [0.032881718, 0.0002011916]),
                (4382, [-0.027210286, -0.07033966]),
            ],
        },
        Pin {
            name: "linear EQ band switch",
            kind: 0,
            params: &[
                (64, 2.0),
                (15, 1.0),
                (16, 2.0),
                (17, 9e+02),
                (18, 9.0),
                (30, 1.0),
                (31, 2.0),
                (32, 4e+03),
                (33, -9.0),
                (65, 0.0),
            ],
            lanes: &[(
                15,
                &[
                    (0.0, 1.0),
                    (0.030958333333333334, 1.0),
                    (0.030958333333333334, 0.0),
                    (0.4059583333333333, 0.0),
                    (0.4059583333333333, 1.0),
                ],
            )],
            expected: &[
                (943, [0.04333249, 0.025643198]),
                (3451, [-0.04333249, 0.070488594]),
                (5511, [-0.10315342, 0.07127965]),
            ],
        },
        Pin {
            name: "linear EQ band channel",
            kind: 0,
            params: &[
                (64, 2.0),
                (15, 1.0),
                (16, 2.0),
                (17, 9e+02),
                (18, 9.0),
                (30, 1.0),
                (31, 2.0),
                (32, 4e+03),
                (33, -9.0),
                (65, 1.0),
            ],
            lanes: &[(
                51,
                &[
                    (0.0, 0.0),
                    (0.030958333333333334, 0.0),
                    (0.030958333333333334, 3.0),
                    (0.4059583333333333, 3.0),
                    (0.4059583333333333, 1.0),
                ],
            )],
            expected: &[
                (1396, [0.10027656, 0.03793077]),
                (4403, [-0.015621173, 0.037930783]),
                (6023, [-0.10394722, 0.07127756]),
            ],
        },
        Pin {
            name: "linear EQ solo",
            kind: 0,
            params: &[
                (64, 2.0),
                (15, 1.0),
                (16, 2.0),
                (17, 9e+02),
                (18, 9.0),
                (30, 1.0),
                (31, 2.0),
                (32, 4e+03),
                (33, -9.0),
                (65, 1.0),
            ],
            lanes: &[(
                72,
                &[
                    (0.0, 0.0),
                    (0.030958333333333334, 0.0),
                    (0.030958333333333334, 4.0),
                    (0.4059583333333333, 4.0),
                    (0.4059583333333333, 0.0),
                ],
            )],
            expected: &[
                (2061, [0.013316222, 0.023373973]),
                (4095, [0.013316218, -0.013891031]),
                (5903, [0.013316211, 0.02010189]),
            ],
        },
    ]);
}

const STEPS: [f32; 8] = [1.0, 0.2, 0.7, 0.0, 1.0, 0.4, 0.1, 0.9];

fn shutter(changed: &[(usize, f32)]) -> Value {
    let mut params = device_params(19, changed);
    params[28..36].copy_from_slice(&STEPS);
    json!({"builtinKind":19, "params":params})
}

/// `first` until frame 743, `second` for 9000 frames, then `third`.
fn steps(first: f32, second: f32, third: f32) -> Value {
    let [on, off] = [743.0, 9743.0].map(|frame| frame / 24_000.0);
    json!([
        {"beat":0, "value":first, "curve":0},
        {"beat":on, "value":first, "curve":0}, {"beat":on, "value":second, "curve":0},
        {"beat":off, "value":second, "curve":0}, {"beat":off, "value":third, "curve":0}
    ])
}

fn keys() -> Value {
    let notes: Vec<_> = [
        (60, 0.01, 0.2, 0.8),
        (67, 0.13, 0.4, 0.9),
        (72, 0.47, 0.6, 0.8),
        (64, 1.1, 1.5, 0.7),
    ]
    .map(|(pitch, start, length, velocity)| {
        json!({"pitch":pitch, "start":start, "length":length, "velocity":velocity})
    })
    .into();
    json!({
        "type":1, "volume":1, "pan":0, "instrument":{"kind":0},
        "midiClips":[{"startBeat":0, "lengthBeats":4, "notes":notes}]
    })
}

fn song(tracks: Value) -> Value {
    json!({
        "formatVersion":39, "mixer":{"panLaw":"balance"}, "transport":{"bpm":120}, "master":{},
        "tracks":tracks
    })
}

// Shutter.h 150-160 and Device.h 155. Nota decides once per call, after its lanes are set, if
// the call hands notes to the pattern. A keyed Shutter hears the sound and the notes of its key.
#[test]
fn notes_restart_a_moving_shutter_pattern_like_nota() {
    let owner = |target: f32, retrigger: f32, parameter: u32, points: Value| {
        let mut track = keys();
        track["devices"] = json!([shutter(&[
            (0, 0.0),
            (16, target),
            (17, 0.0),
            (18, 1.0),
            (20, 0.1),
            (22, 0.0),
            (24, retrigger),
        ])]);
        track["automation"] = json!([
            {"target":2, "deviceIndex":0, "paramIndex":parameter, "points":points}
        ]);
        song(json!([track]))
    };
    let keyed = |retrigger: f32, automation: Value| {
        let mut device = shutter(&[
            (0, 0.7),
            (16, 0.5),
            (17, 0.0),
            (18, 0.6),
            (20, 0.1),
            (22, 0.0),
            (24, retrigger),
        ]);
        device["sidechainSource"] = json!(0);
        song(json!([keys(), {
            "type":0, "volume":1, "pan":0,
            "audioClips":[{"sample":"samples/clip.wav", "lengthFrames":98_304}],
            "devices":[device], "automation":automation
        }]))
    };
    let retrigger = steps(0.0, 1.0, 0.0);
    let target = steps(0.0, 0.5, 0.0);
    let cases: [(&str, Value, usize, Expected); 6] = [
        (
            "restart moves",
            owner(0.5, 0.0, 24, retrigger.clone()),
            1024,
            &[
                (3774, [0.095602065, 0.095602065]),
                (5275, [-0.059460156, -0.059460156]),
                (9536, [0.039366104, 0.039366104]),
            ],
        ),
        (
            "restart moves",
            owner(0.5, 0.0, 24, retrigger.clone()),
            CALL,
            &[
                (3085, [-0.032889076, -0.032889076]),
                (6131, [-0.017750429, -0.017750429]),
                (9169, [0.019464586, 0.019464586]),
            ],
        ),
        (
            "target moves",
            owner(0.0, 1.0, 16, target.clone()),
            1024,
            &[
                (6475, [0.013366824, 0.013366824]),
                (8067, [0.013236613, 0.013236613]),
                (9658, [0.03904725, 0.03904725]),
            ],
        ),
        (
            "target moves",
            owner(0.0, 1.0, 16, target),
            CALL,
            &[
                (4141, [0.023943266, 0.023943266]),
                (6720, [0.013224897, 0.013224897]),
                (9169, [0.039668247, 0.039668247]),
            ],
        ),
        (
            "keyed",
            keyed(1.0, json!([])),
            1024,
            &[
                (1501, [0.03681484, 0.069960445]),
                (3002, [-0.00089002214, 0.13445452]),
            ],
        ),
        (
            "keyed, restart moves",
            keyed(
                0.0,
                json!([{"target":2, "deviceIndex":0, "paramIndex":24, "points":retrigger}]),
            ),
            1024,
            &[
                (1501, [0.03681484, 0.069960445]),
                (4322, [0.1833806, 0.11156513]),
            ],
        ),
    ];
    let wrong: Vec<_> = cases
        .iter()
        .flat_map(|(name, song, call, expected)| {
            let pcm = play(song, RATE, expected.last().unwrap().0, *call);
            wrong_frames(&format!("{name}, call {call}"), expected, pcm)
        })
        .collect();
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

// RackDevice.cpp 60-79, 221 and 266. A rack aligns its paths by the look-aheads at the start of
// each call.
#[test]
fn racks_follow_a_moving_look_ahead_like_nota() {
    let child = |kind: u32, changed: &[(usize, f32)]| Child {
        kind: kind as i32,
        params: device_params(kind, changed),
        ..Child::default()
    };
    let play_rack = |rack: &RackState, automation: Value, last: usize| {
        let dir = tempfile::tempdir().unwrap();
        for folder in ["samples", "plugin-states"] {
            std::fs::create_dir(dir.path().join(folder)).unwrap();
        }
        std::fs::write(
            dir.path().join("plugin-states/rack.bin"),
            rack.encode().unwrap(),
        )
        .unwrap();
        let project = song(json!([{
            "type":0, "volume":1, "pan":0,
            "audioClips":[{"sample":"samples/clip.wav", "lengthFrames":98_304}],
            "devices":[{"builtinKind":5, "state":"plugin-states/rack.bin"}],
            "automation":[automation]
        }]));
        play_in(dir.path(), &project, RATE, last, CALL)
    };
    let nested = |parameter: u32, points: Value| {
        json!({
            "target":2, "deviceIndex":0, "chain":0, "slot":0,
            "paramIndex":parameter, "points":points
        })
    };
    let rack = |kind: u32, changed: &[(usize, f32)]| {
        let mut rack = RackState::empty(RackKind::Audio);
        rack.chains = vec![
            Chain {
                effects: vec![child(kind, changed)],
                ..Chain::default()
            },
            Chain {
                effects: vec![child(4, &[(0, -3.0)])],
                ..Chain::default()
            },
        ];
        rack.dry_wet = 0.6;
        rack
    };
    let compressor = rack(1, &[(0, -30.0), (1, 6.0)]);
    let mut mapped = compressor.clone();
    mapped.mappings.push(MacroMapping {
        macro_index: 0,
        chain: 0,
        device: 0,
        parameter: 7,
        min: 0.0,
        max: 10.0,
        curve: 0,
    });
    let mut series = rack(14, &[(0, -9.0), (1, 6.0), (5, 2.0)]);
    series.mode = 1;
    let cases: [(&str, RackState, Value, Expected); 4] = [
        (
            "Compressor lane",
            compressor,
            nested(7, steps(0.0, 5.0, 2.0)),
            &[
                (745, [-0.039532002, 0.09996929]),
                (2247, [-0.0828113, -0.04608564]),
                (3756, [-0.08102434, -0.04094961]),
            ],
        ),
        (
            "Compressor macro",
            mapped,
            json!({"target":3, "deviceIndex":0, "pluginParamId":"macro1", "points":steps(0.25, 1.0, 0.0)}),
            &[
                (439, [0.22038247, 0.09838503]),
                (1941, [0.101338826, 0.089416616]),
                (3457, [0.12074827, 0.13512306]),
            ],
        ),
        (
            "Ceiling lane in series",
            series,
            nested(5, steps(2.0, 9.0, 0.0)),
            &[
                (1969, [0.003378307, 0.00033995317]),
                (3521, [0.0027335135, 0.00957937]),
                (5073, [-0.016440213, 0.019694513]),
            ],
        ),
        (
            "Level lane",
            rack(18, &[(7, 1.0)]),
            nested(7, steps(1.0, 0.0, 1.0)),
            &[
                (1280, [0.1275747, 0.056952994]),
                (2781, [0.13773903, 0.16135144]),
                (4282, [0.055095617, -0.15741605]),
            ],
        ),
    ];
    let wrong: Vec<_> = cases
        .iter()
        .flat_map(|(name, rack, automation, expected)| {
            let pcm = play_rack(rack, automation.clone(), expected.last().unwrap().0);
            wrong_frames(name, expected, pcm)
        })
        .collect();
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

// RenderParameterAutomation.cpp 104 and 131 pass over these lanes.
#[test]
fn lanes_on_configuration_settings_do_nothing() {
    for (kind, changed, parameter, values) in [
        (0, &[(15, 1.0), (17, 900.0), (18, 9.0)][..], 64, [0.0, 2.0]),
        (
            0,
            &[(15, 1.0), (17, 900.0), (18, 9.0), (64, 2.0)],
            65,
            [0.0, 3.0],
        ),
        (4, &[], 15, [0.0, 1.0]),
        (13, &[(0, 1.0)], 135, [0.0, 1.0]),
        (19, &[(16, 0.5), (18, 1.0)], 27, [0.0, 1.0]),
        (27, &[], 22, [0.0, 1.0]),
        (27, &[], 28, [0.0, 1.0]),
        (27, &[], 31, [0.0, 1.0]),
        (29, &[], 4, [0.0, 1.0]),
        (29, &[], 5, [0.0, 1.0]),
    ] {
        let render = |lanes: Value| {
            let project = song(json!([{
                "type":0, "volume":1, "pan":0,
                "audioClips":[{"sample":"samples/clip.wav", "lengthFrames":98_304}],
                "devices":[{"builtinKind":kind, "params":device_params(kind, changed)}],
                "automation":lanes
            }]));
            play(&project, RATE, 8191, CALL)
        };
        let lane = json!([{
            "target":2, "deviceIndex":0, "paramIndex":parameter,
            "points":steps(values[0], values[1], values[0])
        }]);
        let plain = render(json!([]));
        assert!(plain.iter().flatten().any(|sample| sample.abs() > 0.01));
        assert!(
            render(lane) == plain,
            "device {kind}, parameter {parameter}"
        );
    }
}

// EngineDeviceParams.cpp 116-131. Nota keeps a playing device through an edit of its look-ahead.
#[test]
fn an_edited_look_ahead_keeps_the_device_like_nota() {
    let id = EffectId {
        node: NodeId::Track(0),
        slot: Some(0),
    };
    let cases: [(&str, u32, Changed, usize, f32, Expected); 3] = [
        (
            "Compressor",
            1,
            &[(0, -30.0), (1, 6.0), (7, 0.0)],
            7,
            5.0,
            &[
                (2054, [0.05267695, -0.04237059]),
                (2234, [0.06130458, -0.027865717]),
                (4062, [0.05423999, -0.025182853]),
            ],
        ),
        (
            "Ceiling",
            14,
            &[(0, -9.0), (1, 6.0), (5, 0.0)],
            5,
            9.0,
            &[
                (2466, [-0.14846738, 0.026512029]),
                (2692, [-0.15215696, 0.103249356]),
                (5404, [-0.2051404, -0.0512851]),
            ],
        ),
        (
            "Level",
            18,
            &[(0, 0.5), (7, 1.0)],
            7,
            0.0,
            &[
                (2051, [0.019334951, 0.102199025]),
                (2215, [-0.082864076, 0.096674755]),
                (4048, [0.15467961, 0.0055242716]),
            ],
        ),
    ];
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("samples")).unwrap();
    Audio {
        sample_rate: RATE,
        frames: clip(98_304),
    }
    .write_wav(&dir.path().join("samples/clip.wav"))
    .unwrap();
    let mut wrong = Vec::new();
    for (name, kind, changed, index, value, expected) in cases {
        let prepare = |changed: &[(usize, f32)]| {
            let project = song(json!([{
                "type":0, "volume":1, "pan":0,
                "audioClips":[{"sample":"samples/clip.wav", "lengthFrames":98_304}],
                "devices":[{"builtinKind":kind, "params":device_params(kind, changed)}]
            }]));
            std::fs::write(dir.path().join("project.json"), project.to_string()).unwrap();
            Renderer::prepare(&ProjectDocument::open(dir.path()).unwrap(), RATE).unwrap()
        };
        let mut engine = prepare(changed);
        let mut pcm = engine.render(2048, 1024).unwrap().frames;
        let mut next = prepare(&[changed, &[(index, value)]].concat());
        let latency = next.main_latency();
        assert_ne!(latency, engine.main_latency());
        next.seek(engine.position());
        let index = index as u32;
        next.continue_insert_from(
            &mut engine,
            id,
            InsertContinuation::Parameter { index, value },
        );
        assert_eq!(next.main_latency(), latency);
        pcm.extend(next.render(4096, 1024).unwrap().frames);
        wrong.extend(wrong_frames(name, expected, pcm));
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

#[test]
fn wrong_frames_rejects_non_finite_samples_on_either_side() {
    let valid = vec![[0.25, -0.5]];
    assert!(wrong_frames("ok", &[(0, [0.25, -0.5])], valid.clone()).is_empty());
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        assert_eq!(
            wrong_frames("actual-left", &[(0, [0.25, -0.5])], vec![[bad, -0.5]]).len(),
            1
        );
        assert_eq!(
            wrong_frames("actual-right", &[(0, [0.25, -0.5])], vec![[0.25, bad]]).len(),
            1
        );
        assert_eq!(
            wrong_frames("expected-left", &[(0, [bad, -0.5])], valid.clone()).len(),
            1
        );
        assert_eq!(
            wrong_frames("expected-right", &[(0, [0.25, bad])], valid.clone()).len(),
            1
        );
    }
}
