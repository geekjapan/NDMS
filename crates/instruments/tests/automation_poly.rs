// SPDX-License-Identifier: AGPL-3.0-only

#[path = "physical/support.rs"]
#[allow(dead_code)]
mod support;

use ndms_instruments::{
    Instrument, REGISTRATIONS, named_automation_parameter, supports_live_parameter,
};
use ndms_midi::MidiEvent;
use ndms_project::ProjectDocument;
use serde_json::json;
use support::{RATE, no_allocations, note};

fn synth(kind: i32) -> Instrument {
    Instrument::prepare_with_state(&ProjectDocument::new(), &json!({"kind":kind}), None, RATE)
        .unwrap()
}

fn set(synth: &mut Instrument, kind: i32, controls: &[(&str, f32)]) {
    let row = REGISTRATIONS.iter().find(|r| r.kind == kind).unwrap();
    for &(name, value) in controls {
        let index = row.parameters.iter().position(|p| p.id == name).unwrap();
        synth.set_automated_parameter(index, value);
    }
}

fn check_lanes(kind: i32, count: usize) {
    let row = REGISTRATIONS.iter().find(|r| r.kind == kind).unwrap();
    assert_eq!(row.parameters.len(), count);
    for (index, p) in row.parameters.iter().enumerate() {
        let expected = (p.id != "view").then_some(p.id);
        assert_eq!(
            named_automation_parameter(kind, index),
            expected,
            "{}",
            p.id
        );
        assert_eq!(
            supports_live_parameter(kind, index),
            expected.is_some(),
            "{}",
            p.id
        );
    }
    assert_eq!(named_automation_parameter(kind, count), None);
}

#[test]
fn bass_exposes_all_sound_parameters() {
    check_lanes(7, 45);
}

#[test]
fn bass_releases_poly_notes_after_switching_to_mono() {
    let mut bass = synth(7);
    let mut pcm = [[0.; 2]; 512];
    no_allocations(|| {
        set(&mut bass, 7, &[("mono", 0.), ("release", 0.)]);
        bass.process(&mut pcm, &[note(0, 57, 127), note(128, 65, 127)]);
        assert!(pcm[256..].iter().flatten().any(|v| v.abs() > 0.01));
        set(&mut bass, 7, &[("mono", 0.5)]);
        bass.process(&mut pcm, &[note(0, 65, 0), note(32, 57, 0)]);
        assert!(pcm[192..].iter().flatten().all(|v| *v == 0.));
    });
}

// Last frame in each slice from Nota ea4778c2 at 48 kHz, velocity 1.
type Slice<'a> = (usize, &'a [(&'a str, f32)], &'a [MidiEvent], [f32; 2]);

fn check_slices(kind: i32, slices: &[Slice<'_>]) {
    let mut device = synth(kind);
    device.set_transport(1.375, 24_000., true);
    let mut pcm = vec![[0.; 2]; 11_000];
    let mut frame = 0;
    for &(n, controls, events, expected) in slices {
        no_allocations(|| {
            set(&mut device, kind, controls);
            device.process(&mut pcm[..n], events);
        });
        frame += n;
        for (v, reference) in pcm[n - 1].into_iter().zip(expected) {
            assert!(
                (v - reference).abs() < 2e-6,
                "frame {frame} expected {reference}, got {v}"
            );
        }
    }
}

#[test]
fn bass_high_pass_and_notch_use_resonance_before_the_next_filter_tick() {
    check_slices(
        7,
        &[
            (
                173,
                &[("filtype", 0.333)],
                &[note(0, 57, 127)],
                [-0.000_060_959_054; 2],
            ),
            (1, &[("filreso", 0.95)], &[], [0.000_450_353_7; 2]),
            (36, &[], &[], [0.000_511_218_9; 2]),
            (147, &[("filreso", 0.2)], &[], [0.001_597_785; 2]),
            (
                1,
                &[("filtype", 1.), ("filreso", 0.4)],
                &[],
                [-0.403_161_85; 2],
            ),
            (28, &[], &[], [-0.347_971_65; 2]),
        ],
    );
}

#[test]
fn bass_changes_tuning_filter_and_envelope_during_a_note() {
    check_slices(
        7,
        &[
            (173, &[], &[note(0, 57, 127)], [0.420_756_6; 2]),
            (
                89,
                &[
                    ("oscoctave", 0.75),
                    ("oscsemi", 0.625),
                    ("subwave", 0.5),
                    ("suboctave", 0.5),
                ],
                &[],
                [0.415_189_7; 2],
            ),
            (
                157,
                &[
                    ("filtype", 1. / 3.),
                    ("filslope", 0.),
                    ("lfowave", 0.25),
                    ("lfopitch", 0.523),
                ],
                &[],
                [0.010_728_286; 2],
            ),
            (
                101,
                &[
                    ("bend", 0.85),
                    ("bendrange", 0.91),
                    ("dcurve", 0.2),
                    ("rcurve", 0.8),
                    ("fdcurve", 0.4),
                    ("frcurve", 0.1),
                    ("envexp", 0.5),
                    ("fenvexp", 0.5),
                ],
                &[],
                [-0.021_479_867; 2],
            ),
            (
                91,
                &[("legato", 1.)],
                &[note(0, 62, 127)],
                [-0.231_874_23; 2],
            ),
            (113, &[], &[note(0, 62, 0)], [-0.260_382_62; 2]),
            (
                93,
                &[("envexp", 0.), ("fenvexp", 0.), ("mono", 0.)],
                &[note(0, 65, 127)],
                [-0.030_035_488; 2],
            ),
            (
                162,
                &[("mono", 1.)],
                &[note(0, 65, 0), note(0, 57, 0)],
                [-0.111_482_7; 2],
            ),
        ],
    );
}

#[test]
fn volt_switches_oscillators_filters_and_stacks_without_restarting_the_note() {
    check_slices(
        6,
        &[
            (173, &[], &[note(0, 57, 127)], [0.1165263; 2]),
            (
                89,
                &[
                    ("osc1wave", 0.333333),
                    ("osc1octave", 0.667),
                    ("osc1semi", 0.625),
                    ("osc1detune", 0.125),
                    ("osc2wave", 1.),
                    ("osc2semi", 0.75),
                    ("osc2octave", 0.33),
                    ("osc2detune", 0.35),
                ],
                &[],
                [-0.1119765; 2],
            ),
            (
                157,
                &[
                    ("fil1type", 1.),
                    ("fil2type", 0.33),
                    ("fil1slope", 1.),
                    ("fil2slope", 1.),
                    ("amp2level", 0.75),
                    ("fil1tof2", 0.47),
                ],
                &[],
                [0.08397897; 2],
            ),
            (
                101,
                &[
                    ("lfo1shape", 1.),
                    ("lfo1sync", 1.),
                    ("lfo2sync", 0.6),
                    ("lfo2shape", 0.333333),
                    ("fil1lfo", 0.68),
                    ("fil2lfo", 0.28),
                ],
                &[],
                [0.03189377; 2],
            ),
            (
                113,
                &[
                    ("univoices", 1.),
                    ("unispread", 0.75),
                    ("unison", 0.2),
                    ("osc1phase", 0.25),
                    ("osc2phase", 0.75),
                ],
                &[],
                [0.05431387, -0.05667013],
            ),
            (93, &[("univoices", 0.)], &[], [0.1875024; 2]),
            (
                162,
                &[
                    ("bend", 0.9),
                    ("bendrange", 0.72),
                    ("vibwheel", 1.),
                    ("modwheel", 0.51),
                    ("vibamt", 0.65),
                    ("envexp", 1.),
                    ("fenvexp", 1.),
                ],
                &[note(0, 65, 127)],
                [-0.1245339; 2],
            ),
            (
                137,
                &[("mono", 1.)],
                &[note(0, 65, 0), note(0, 57, 0)],
                [-0.04531221; 2],
            ),
            (11000, &[], &[], [0.; 2]),
        ],
    );
}

#[test]
fn volt_retargets_macros_and_clears_modulation_on_a_held_note() {
    check_slices(
        6,
        &[
            (
                183,
                &[
                    ("lfo1sync", 0.85),
                    ("lfo1fade", 0.2),
                    ("lfo2fade", 0.12),
                    ("lfo2shape", 0.666667),
                    ("lfo1shape", 0.34),
                    ("modwheel", 0.45),
                ],
                &[note(0, 57, 127)],
                [0.1124189; 2],
            ),
            (
                91,
                &[
                    ("mtx2_0", 0.61),
                    ("mtx3_5", 0.83),
                    ("mtx1_4", 0.34),
                    ("mtx6_2", 0.85),
                ],
                &[],
                [-0.08955257, -0.09834035],
            ),
            (
                184,
                &[
                    ("mac0dest", 0.09090909),
                    ("mac0amt", 0.12),
                    ("mac0val", 0.95),
                    ("mac7dest", 0.7272727),
                    ("mac7amt", 0.85),
                    ("mac7val", 0.6),
                ],
                &[],
                [-0.0775707, -0.09119193],
            ),
            (
                93,
                &[
                    ("osc1level", 0.49),
                    ("mac0dest", 1.),
                    ("mac7val", 0.),
                    ("mtx2_0", 0.5),
                    ("mtx3_5", 0.5),
                ],
                &[],
                [0.01398684, 0.003888341],
            ),
            (
                203,
                &[("mtx6_2", 0.5), ("mtx1_4", 0.5), ("mac0val", 0.)],
                &[],
                [-0.02393913; 2],
            ),
            (171, &[], &[note(0, 57, 0)], [-0.09895201; 2]),
            (11000, &[], &[], [0.; 2]),
        ],
    );
}

#[test]
fn volt_exposes_every_parameter_except_card_size() {
    check_lanes(6, 150);
}

#[test]
fn volt_activates_every_matrix_cell_and_macro_destination() {
    let initial = || {
        let mut volt = synth(6);
        set(
            &mut volt,
            6,
            &[
                ("modwheel", 0.73),
                ("fil1tof2", 0.8),
                ("amp2level", 0.65),
                ("fil1lfo", 0.6),
                ("fil2lfo", 0.65),
                ("lfo1rate", 0.85),
                ("lfo2rate", 0.91),
            ],
        );
        volt.process(&mut [[0.; 2]; 193], &[note(0, 69, 127)]);
        volt
    };
    let mut plain = [[0.; 2]; 512];
    initial().process(&mut plain, &[]);
    let check = |controls: &[(&str, f32)]| {
        let mut volt = initial();
        let mut pcm = [[0.; 2]; 512];
        no_allocations(|| {
            set(&mut volt, 6, controls);
            volt.process(&mut pcm, &[]);
        });
        assert!(pcm.iter().flatten().all(|x| x.is_finite()));
        assert!(pcm != plain, "{controls:?}");
    };
    for source in 0..7 {
        for dest in 0..6 {
            check(&[(&format!("mtx{source}_{dest}"), 0.81)]);
        }
    }
    for dest in 0..12 {
        let slot = dest % 8;
        check(&[
            (&format!("mac{slot}val"), 0.73),
            (&format!("mac{slot}dest"), dest as f32 / 11.),
            (&format!("mac{slot}amt"), 0.85),
        ]);
    }
}

#[test]
fn volt_advances_unused_sources_before_a_route_is_automated() {
    for control in ["mtx2_5", "noise", "vibamt"] {
        let mut silent = synth(6);
        let mut active = synth(6);
        let mut a = [[0.; 2]; 512];
        let mut b = a;
        silent.process(&mut a, &[]);
        active.process(&mut b, &[note(0, 69, 127)]);
        for device in [&mut silent, &mut active] {
            set(device, 6, &[(control, 0.85)]);
        }
        silent.process(&mut a, &[note(0, 69, 127)]);
        active.process(
            &mut b,
            &[
                support::event(0, ndms_midi::MidiEventKind::AllNotesOff),
                note(0, 69, 127),
            ],
        );
        assert!(a == b, "{control}");
    }
}

#[test]
fn synced_volt_steps_do_not_move_when_the_host_splits_a_block() {
    for (shape, route) in [(1., "mtx2_5"), (2. / 3., "mtx2_4")] {
        let render = |block: usize, transport_per_block: bool| {
            let mut volt = synth(6);
            set(
                &mut volt,
                6,
                &[("lfo1shape", shape), ("lfo1sync", 1.), (route, 0.89)],
            );
            let mut pcm = vec![[0.; 2]; 17_253];
            volt.set_transport(0., 24_000., true);
            let start = [note(0, 57, 127)];
            no_allocations(|| {
                for (index, frames) in pcm.chunks_mut(block).enumerate() {
                    if transport_per_block {
                        volt.set_transport((index * block) as f64 / 24_000., 24_000., true);
                    }
                    volt.process(frames, if index == 0 { &start } else { &[] });
                }
            });
            pcm
        };
        let expected = render(17_253, false);
        for (block, transport) in [(1, false), (73, false), (97, true), (128, true)] {
            for (frame, (a, b)) in render(block, transport).iter().zip(&expected).enumerate() {
                assert_eq!(a, b, "shape {shape}, block {block}, frame {frame}");
            }
        }
    }
}

#[test]
fn removing_all_lanes_matches_resetting_controls_on_the_sounding_voice() {
    for kind in [6, 7] {
        let row = REGISTRATIONS.iter().find(|r| r.kind == kind).unwrap();
        // Track graphs retain control values for the handoff between edits.
        let track = json!({"instrument": {"kind": kind}});
        let prepare = || Instrument::prepare(&ProjectDocument::new(), &track, RATE).unwrap();
        let mut playing = prepare();
        let mut restored = prepare();
        let mut reference = prepare();
        let mut actual = [[0.; 2]; 311];
        let mut expected = actual;
        no_allocations(|| {
            for device in [&mut playing, &mut reference] {
                device.process(&mut actual, &[note(0, 57, 91)]);
                for (index, p) in row.parameters.iter().enumerate() {
                    if p.id != "view" {
                        // Fill all 42 matrix cells in the same slice.
                        device.set_automated_parameter(
                            index,
                            if index % 2 == 0 { 0.44 } else { 0.56 },
                        );
                    }
                }
                device.process(&mut actual, &[]);
                assert!(actual.iter().flatten().any(|v| v.abs() > 0.001));
            }
            restored.continue_midi_routing_from(&mut playing);
            for (index, p) in row.parameters.iter().enumerate() {
                if p.id != "view" {
                    reference.set_automated_parameter(index, p.default);
                }
            }
            restored.process(&mut actual, &[]);
            reference.process(&mut expected, &[]);
        });
        assert!(actual.iter().flatten().any(|v| v.abs() > 0.001));
        assert!(actual == expected, "{}", row.slug);
    }
}
