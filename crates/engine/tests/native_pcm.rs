// SPDX-License-Identifier: AGPL-3.0-only

//! PCM rendered by Nota at ea4778c2 with multiply-adds contracted inside each statement. The song
//! holds one clip and one device, and Nota renders it in calls of 8192 frames.
//! The clip has gaps that are long enough to put every device to sleep.

use ndms_engine::Renderer;
use ndms_media::Audio;
use ndms_project::ProjectDocument;
use serde_json::json;

type Frame = [f32; 2];

const RATE: u32 = 48_000;
const CALL: usize = 8192;
const TOLERANCE: f32 = 2e-6;

struct Pin {
    name: &'static str,
    kind: u32,
    params: &'static [(usize, f32)],
    lanes: &'static [(usize, &'static [(f64, f64)])],
    expected: &'static [(usize, Frame)],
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

fn render(pin: &Pin, span: usize) -> Vec<Frame> {
    let mut params: Vec<_> = ndms_effects::builtin_parameters(pin.kind)
        .unwrap()
        .iter()
        .map(|parameter| parameter.default)
        .collect();
    for &(index, value) in pin.params {
        params[index] = value;
    }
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
    let last = pin.expected.last().unwrap().0;
    let frames = (last + 1).next_multiple_of(CALL);
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("samples")).unwrap();
    Audio {
        sample_rate: RATE,
        frames: clip(98_304),
    }
    .write_wav(&dir.path().join("samples/clip.wav"))
    .unwrap();
    let project = json!({
        "formatVersion":39, "mixer":{"panLaw":"balance"}, "transport":{"bpm":120}, "master":{},
        "tracks":[{
            "type":0, "volume":1, "pan":0,
            "audioClips":[{"sample":"samples/clip.wav", "lengthFrames":98_304}],
            "devices":[{"builtinKind":pin.kind, "params":params}],
            "automation":lanes
        }]
    });
    std::fs::write(dir.path().join("project.json"), project.to_string()).unwrap();
    let doc = ProjectDocument::open(dir.path()).unwrap();
    Renderer::prepare(&doc, RATE)
        .unwrap()
        .render(frames, span)
        .unwrap()
        .frames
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
            .flat_map(|(pin, pcm)| {
                pin.expected.iter().filter_map(move |&(frame, expected)| {
                    let actual = pcm[frame];
                    let off = (0..2).any(|c| (actual[c] - expected[c]).abs() > TOLERANCE);
                    off.then(|| format!("{}, frame {frame}: {actual:?} != {expected:?}", pin.name))
                })
            })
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
                (3, -22.1600354),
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
                (37, 13940.9635),
                (38, -13.0815303),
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
