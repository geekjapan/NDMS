// SPDX-License-Identifier: AGPL-3.0-only

#[path = "physical/support.rs"]
#[allow(dead_code)]
mod support;

use ndms_instruments::{
    Instrument, REGISTRATIONS, automation_release_frames, named_automation_parameter,
};
use ndms_project::ProjectDocument;
use serde_json::json;
use support::{RATE, data, no_allocations, note};

fn defaults(kind: i32) -> Vec<f32> {
    REGISTRATIONS
        .iter()
        .find(|r| r.kind == kind)
        .unwrap()
        .parameters
        .iter()
        .map(|p| p.default)
        .collect()
}

fn prepare(kind: i32, values: &[f32]) -> Instrument {
    Instrument::prepare_with_state(
        &ProjectDocument::new(),
        &json!({"kind":kind}),
        Some(&data(values.iter().copied())),
        RATE,
    )
    .unwrap()
}

fn assert_controls(kind: i32, expected: usize) {
    let parameters = REGISTRATIONS
        .iter()
        .find(|r| r.kind == kind)
        .unwrap()
        .parameters;
    assert_eq!(parameters.len(), expected);
    for (index, p) in parameters.iter().enumerate() {
        assert_eq!(
            named_automation_parameter(kind, index),
            (p.id != "view").then_some(p.id),
            "{kind} {}",
            p.id
        );
    }
    assert_eq!(named_automation_parameter(kind, parameters.len()), None);
}

#[test]
fn physical_resonators_and_contact_are_captured_on_strike() {
    let mut values = defaults(2);
    values[21] = 1.;
    let mut played = prepare(2, &values);
    let mut reference = prepare(2, &values);
    let mut a = [[0.; 2]; 256];
    let mut b = a;
    no_allocations(|| {
        played.process(&mut a[..17], &[note(0, 69, 127)]);
        reference.process(&mut b[..17], &[note(0, 69, 127)]);
        for index in [
            1, 13, 14, 15, 16, 17, 18, 19, 20, 22, 23, 24, 25, 26, 27, 28, 29, 31, 32,
        ] {
            played.set_automated_parameter(index, 0.87);
        }
        played.process(&mut a[17..], &[]);
        reference.process(&mut b[17..], &[]);
        assert_eq!(a, b);
        played.process(&mut a, &[note(0, 69, 127)]);
        reference.process(&mut b, &[note(0, 69, 127)]);
        assert_ne!(a, b);
    });
    assert_controls(2, 41);
}

#[test]
fn physical_noteoff_lane_covers_the_slowest_release_even_on_a_descending_ramp() {
    let mut values = defaults(2);
    values[33] = 1.;
    let mut played = prepare(2, &values);
    let short = played.tail_frames();
    played.set_automated_parameter(33, 0.);
    assert!(played.tail_frames() > short);
    assert!(automation_release_frames(2, 33, 1., RATE.into()) >= played.tail_frames());
}

fn controls(device: &mut Instrument, updates: &[(usize, f32)]) {
    for &(index, value) in updates {
        device.set_automated_parameter(index, value);
    }
}

fn compare_native(pcm: &[[f32; 2]], expected: &[(usize, f32)], tolerance: f32) {
    for &(offset, sample) in expected {
        let actual = pcm[offset][0];
        assert!(
            (sample - actual).abs() <= tolerance,
            "frame {offset}: {actual} vs {sample}"
        );
    }
}

#[test]
fn physical_live_noise_serial_mix_and_new_mono_strike_match_native() {
    let mut p = prepare(2, &defaults(2));
    let mut pcm = [[0.; 2]; 4096];
    no_allocations(|| {
        controls(&mut p, &[(4, 0.32), (21, 1.)]);
        p.process(&mut pcm[..17], &[note(0, 69, 127)]);
        controls(&mut p, &[(1, 0.9), (13, 0.87), (31, 0.63)]);
        p.process(&mut pcm[17..256], &[]);
        controls(&mut p, &[(30, 1.), (40, 1.), (6, 1.)]);
        p.process(&mut pcm[256..512], &[]);
        p.set_automated_parameter(36, 1.);
        p.process(&mut pcm[512..1024], &[note(0, 69, 127)]);
        p.set_automated_parameter(33, 0.99);
        p.process(&mut pcm[1024..], &[note(0, 69, 0)]);
    });
    compare_native(&pcm, &PHYSICAL_NATIVE, 2e-6);
}
const PHYSICAL_NATIVE: [(usize, f32); 20] = [
    (16, 0.4196737),
    (17, 0.3177094),
    (60, -0.1668076),
    (255, -0.014979),
    (256, 0.05787845),
    (275, 0.1840573),
    (511, -0.1801249),
    (512, 0.01258107),
    (515, 0.377706),
    (740, 0.3577986),
    (1023, -0.1456852),
    (1024, -0.1423183),
    (1025, -0.08022557),
    (1055, -0.1893301),
    (1535, 0.08171508),
    (1536, 0.1065359),
    (1600, -0.004009379),
    (2047, 0.008886313),
    (3000, 0.0005585875),
    (4095, 6.212385e-06),
];

#[test]
fn keys_retains_the_struck_pickup_and_updates_the_cabinet_and_pedal() {
    let mut k = prepare(16, &defaults(16));
    let mut pcm = [[0.; 2]; 4096];
    no_allocations(|| {
        k.process(&mut pcm[..256], &[note(0, 69, 127)]);
        controls(&mut k, &[(0, 1.), (20, 0.9), (21, 0.23), (32, 0.33)]);
        k.process(&mut pcm[256..512], &[]);
        controls(&mut k, &[(13, 1.), (10, 1.), (14, 0.63), (22, 1.)]);
        k.process(&mut pcm[512..1024], &[note(0, 69, 127)]);
        controls(&mut k, &[(27, 1.), (30, 1.)]);
        k.process(&mut pcm[1024..1536], &[note(0, 69, 0)]);
        controls(&mut k, &[(13, 0.), (18, 0.)]);
        k.process(&mut pcm[1536..], &[]);
    });
    compare_native(&pcm, &KEYS_NATIVE, 2e-5);
    assert_controls(16, 36);
}

#[test]
fn keys_latched_timbre_and_effect_bypasses_match_combined_edits() {
    let mut values = defaults(16);
    let mut active = prepare(16, &values);
    let changes = [
        (19, 0.91),
        (18, 0.),
        (25, 0.03),
        (24, 1.),
        (26, 0.9),
        (22, 1.),
        (23, 0.),
        (31, 0.9),
        (30, 1.),
        (27, 1.),
        (4, 0.92),
        (5, 0.76),
        (6, 0.95),
        (0, 0.33),
        (11, 0.),
        (17, 0.),
    ];
    for &(i, v) in &changes {
        values[i] = v;
    }
    let mut saved = prepare(16, &values);
    let mut a = [[0.; 2]; 2048];
    let mut b = a;
    let events = [note(0, 62, 110), note(530, 62, 0)];
    no_allocations(|| {
        controls(&mut active, &changes);
        active.process(&mut a, &events);
        saved.process(&mut b, &events);
        assert!(a == b);
    });
    assert!(automation_release_frames(16, 11, 1., RATE.into()) >= saved.tail_frames());
    saved.set_automated_parameter(13, 1.);
    assert!(automation_release_frames(16, 13, 1., RATE.into()) >= saved.tail_frames());
}
const KEYS_NATIVE: [(usize, f32); 20] = [
    (16, 0.005940299),
    (17, 0.006650544),
    (60, 0.02381674),
    (255, 0.1161844),
    (256, 0.006974596),
    (275, 0.1079585),
    (511, -0.0370334),
    (512, -0.0463219),
    (515, -0.0806194),
    (740, -0.2235935),
    (1023, 0.1619324),
    (1024, 0.1681333),
    (1025, 0.1738345),
    (1055, -0.1119403),
    (1535, -0.006680563),
    (1536, -0.004674039),
    (1600, -0.03658167),
    (2047, 0.000347056),
    (3000, -0.01334558),
    (4095, -0.0157806),
];

#[test]
fn keys_voice_limit_applies_at_the_next_strike_and_cc64_keeps_the_pedal_down() {
    let mut k = prepare(16, &defaults(16));
    let events = std::array::from_fn::<_, 8, _>(|i| note(0, 50 + i as u8, 113));
    let mut a = [[0.; 2]; 512];
    no_allocations(|| {
        k.process(&mut a, &events);
        k.set_automated_parameter(17, 0.);
        k.process(&mut a, &[note(0, 69, 111)]);
        assert_eq!(k.active_voices(), Some(8));
        k.set_automated_parameter(17, 1.);
        k.process(&mut a, &[note(0, 77, 111)]);
        assert_eq!(k.active_voices(), Some(9));
    });
    let mut k = prepare(16, &defaults(16));
    let mut other = prepare(16, &defaults(16));
    let mut b = a;
    no_allocations(|| {
        for instrument in [&mut k, &mut other] {
            instrument.set_automated_parameter(13, 1.);
            instrument.process(
                &mut a,
                &[note(0, 69, 127), support::pedal(1, 127), note(300, 69, 0)],
            );
        }
        k.set_automated_parameter(13, 0.);
        k.process(&mut a, &[]);
        other.process(&mut b, &[]);
        assert_eq!(a, b);
        k.process(&mut a, &[support::pedal(0, 0)]);
        other.process(&mut b, &[support::pedal(0, 0)]);
        assert_ne!(a, b);
    });
}

fn sampler() -> Instrument {
    let audio = ndms_media::Audio {
        sample_rate: 32_000,
        frames: (0..2048)
            .map(|i| [(i % 13 - 6) as f32 / 32., (i % 17 - 8) as f32 / 32.])
            .collect(),
    };
    Instrument::prepare_embedded_sampler(audio, 60, false, None, RATE).unwrap()
}

#[test]
fn sampler_recomputes_boundaries_without_seeking_or_reversing_existing_voices() {
    let mut s = sampler();
    let mut pcm = [[0.; 2]; 192];
    no_allocations(|| {
        s.set_automated_parameter(4, 0.25);
        s.process(&mut pcm, &[note(0, 60, 127)]);
        assert_eq!(s.sample_playheads().unwrap()[0], 640. / 2048.);
        s.set_automated_parameter(6, 1.);
        s.process(&mut pcm, &[]);
        assert_eq!(s.sample_playheads().unwrap()[0], 768. / 2048.);
        controls(&mut s, &[(7, 0.5), (8, 0.25), (9, 0.4)]);
        s.process(&mut pcm, &[]);
        assert!((s.sample_playheads().unwrap()[0] - (896. / 2048. - 0.15)).abs() < 1e-6);
        controls(&mut s, &[(7, 0.), (5, 0.26)]);
        s.process(&mut pcm, &[]);
        assert_eq!(s.active_voices(), Some(0));
        s.set_automated_parameter(5, 0.75);
        s.process(&mut pcm, &[note(0, 60, 127)]);
        assert_eq!(s.sample_playheads().unwrap()[0], 1407. / 2048.);
        controls(&mut s, &[(7, 1.), (4, 1.), (8, 1.), (9, 0.)]);
        s.process(&mut pcm, &[]);
        assert!(pcm.iter().flatten().all(|x| x.is_finite()));
        controls(&mut s, &[(4, 0.), (8, 0.), (9, 1.), (7, 0.5)]);
        s.process(&mut pcm, &[note(0, 60, 127)]);
        assert!(pcm.iter().flatten().any(|x| x.abs() > 0.01));
    });
    assert_controls(1, 62);
}

#[test]
fn sampler_enabling_bend_range_reuses_the_wheel_and_disabling_cc64_releases() {
    let mut s = sampler();
    let mut pcm = [[0.; 2]; 192];
    no_allocations(|| {
        controls(&mut s, &[(7, 0.5), (45, 0.), (13, 0.)]);
        s.process(
            &mut pcm,
            &[
                support::event(0, ndms_midi::MidiEventKind::PitchBend { value: 16383 }),
                note(0, 60, 127),
                support::pedal(1, 127),
            ],
        );
        s.set_automated_parameter(45, 0.5);
        s.process(&mut pcm, &[note(0, 60, 0)]);
        assert!(s.sample_playheads().unwrap()[0] > 256. / 2048.);
        s.set_automated_parameter(49, 0.);
        s.process(&mut pcm, &[]);
        assert_eq!(s.active_voices(), Some(0));
    });
}

/// The card's wheel writes `bend` while it is held (SamplerInstrumentCard.cs:699-710).
#[test]
fn sampler_card_wheel_plays_like_the_bend_control() {
    let mut held = sampler();
    let mut authored = sampler();
    let wheel = held.enable_pitch_wheel().unwrap();
    let mut a = [[0.; 2]; 512];
    let mut b = [[0.; 2]; 512];
    no_allocations(|| {
        for (turn, bend) in [(Some(12_288), 0.75), (Some(0), 0.), (None, 0.5)] {
            match turn {
                Some(value) => wheel.set(value),
                None => wheel.release(),
            }
            authored.set_automated_parameter(44, bend);
            held.process(&mut a, &[note(0, 60, 127)]);
            authored.process(&mut b, &[note(0, 60, 127)]);
            assert!(a.iter().flatten().any(|x| x.abs() > 0.01));
            assert_eq!(a, b, "{turn:?}");
        }
    });
}

#[test]
fn sampler_automated_loop_offsets_filter_envelopes_and_pitch_match_native() {
    let mut s = sampler();
    let mut pcm = [[0.; 2]; 4096];
    no_allocations(|| {
        controls(
            &mut s,
            &[
                (4, 0.125),
                (5, 0.75),
                (7, 0.5),
                (8, 0.25),
                (9, 0.625),
                (60, 0.61),
                (61, 0.1),
            ],
        );
        s.process(&mut pcm[..256], &[note(0, 60, 127)]);
        controls(
            &mut s,
            &[(14, 0.33), (15, 0.71), (57, 1.), (2, 0.75), (3, 0.7)],
        );
        s.process(&mut pcm[256..512], &[]);
        controls(
            &mut s,
            &[
                (6, 1.),
                (58, 1.),
                (9, 0.575),
                (18, 0.003),
                (29, 1.),
                (31, 1.),
                (32, 0.75),
                (34, 0.57),
            ],
        );
        s.process(&mut pcm[512..1024], &[]);
        controls(
            &mut s,
            &[
                (7, 1.),
                (17, 1.),
                (23, 0.6),
                (33, 0.),
                (38, 0.25),
                (39, 0.21),
                (40, 0.63),
            ],
        );
        s.process(&mut pcm[1024..1536], &[note(0, 60, 127)]);
        controls(&mut s, &[(44, 0.6), (45, 0.8), (24, 1.), (13, 0.54)]);
        s.process(&mut pcm[1536..], &[note(0, 60, 0)]);
    });
    compare_native(&pcm, &SAMPLER_NATIVE, 2e-6);
}
const SAMPLER_NATIVE: [(usize, f32); 20] = [
    (16, 0.01043474),
    (17, 0.02209709),
    (60, 0.08838835),
    (255, 0.08838835),
    (256, 5.420731e-05),
    (275, -0.003319054),
    (511, 0.002983574),
    (512, 0.02110726),
    (515, 0.01398941),
    (740, 0.007757751),
    (1023, 0.03618189),
    (1024, 0.003286985),
    (1025, 0.003105655),
    (1055, -0.05198964),
    (1535, -0.0251266),
    (1536, 0.123671),
    (1600, -0.04026825),
    (2047, 0.01043708),
    (3000, -0.009296375),
    (4095, -0.004313809),
];

#[test]
fn sampler_slices_keep_their_own_bounds_after_the_next_slice_moves() {
    use ndms_instruments::{SamplerProgram, sampler_program_state};
    let mut program = SamplerProgram::default();
    program.sliced = true;
    program.set_cuts(vec![256, 768]);
    let state = sampler_program_state(&json!({}), None, &program).unwrap();
    let make = || {
        Instrument::prepare_embedded_sampler(
            ndms_media::Audio {
                sample_rate: RATE,
                frames: (0..1024).map(|i| [i as f32 / 1024.; 2]).collect(),
            },
            60,
            false,
            Some(&state),
            RATE,
        )
        .unwrap()
    };
    let mut s = make();
    let mut reference = make();
    let mut a = [[0.; 2]; 128];
    let mut b = a;
    no_allocations(|| {
        for device in [&mut s, &mut reference] {
            device.process(&mut a, &[note(0, 37, 127)]);
        }
        controls(&mut s, &[(4, 0.5), (5, 0.875), (6, 1.), (7, 0.5)]);
        for _ in 0..3 {
            s.process(&mut a, &[]);
            reference.process(&mut b, &[]);
            assert_eq!(a, b);
        }
        assert_eq!(s.active_voices(), Some(0));
        s.process(&mut a[..32], &[note(0, 37, 127)]);
        assert_eq!(s.sample_playheads().unwrap()[0], 863. / 1024.);
        s.process(&mut a, &[note(0, 38, 127)]);
        assert_eq!(s.active_voices(), Some(0));
    });
}

#[test]
fn sampler_shortening_a_running_loop_never_extrapolates_the_crossfade() {
    let mut s = sampler();
    let mut pcm = [[0.; 2]; 1536];
    no_allocations(|| {
        s.process(&mut pcm, &[note(0, 60, 127)]);
        controls(&mut s, &[(7, 0.5), (9, 0.03), (18, 0.001)]);
        s.process(&mut pcm, &[]);
        let peak = pcm.iter().flatten().map(|x| x.abs()).fold(0., f32::max);
        assert!(peak > 0.01 && peak < 0.2, "peak {peak}");
    });
}

#[test]
fn physical_restarts_the_noise_curve_from_its_current_level_after_a_linear_span() {
    let mut p = prepare(2, &defaults(2));
    let mut pcm = [[0.; 2]; 1024];
    no_allocations(|| {
        controls(&mut p, &[(0, 0.), (4, 0.6), (40, 1.)]);
        p.process(&mut pcm[..256], &[note(0, 69, 127)]);
        p.set_automated_parameter(40, 0.);
        p.process(&mut pcm[256..512], &[]);
        p.set_automated_parameter(40, 1.);
        p.process(&mut pcm[512..], &[]);
    });
    compare_native(
        &pcm,
        &[
            (255, -0.03078794),
            (511, 0.79447454),
            (515, 0.6887604),
            (740, 0.5674782),
            (1023, 0.1727129),
        ],
        2e-6,
    );
}

#[test]
fn keys_preset_pedal_accounts_for_the_longest_automated_tone_bar() {
    let mut values = defaults(16);
    values[13] = 1.;
    let (doc, state) = ProjectDocument::new()
        .with_plugin_state(&data(values.clone()))
        .unwrap();
    let part = json!({"instrument":{"kind":16,"state":state},"automation":[
        {"target":3,"pluginParamId":"decay","points":[{"beat":0,"value":1.}]},
        {"target":3,"pluginParamId":"age","points":[{"beat":0,"value":1.}]}
    ]});
    let applied = Instrument::prepare(&doc, &part, RATE).unwrap();
    values[4] = 1.;
    values[15] = 1.;
    assert_eq!(applied.tail_frames(), prepare(16, &values).tail_frames());
}

#[test]
fn sliced_sampler_tail_includes_pitch_modulation_for_its_own_chain() {
    use ndms_instruments::{SamplerProgram, sampler_program_state};
    let mut program = SamplerProgram::default();
    program.sliced = true;
    program.set_cuts(vec![256, 768]);
    let state = sampler_program_state(&json!({}), None, &program).unwrap();
    let mut sampler = Instrument::prepare_embedded_sampler(
        ndms_media::Audio {
            sample_rate: RATE,
            frames: vec![[0.1; 2]; 1024],
        },
        60,
        false,
        Some(&state),
        RATE,
    )
    .unwrap();
    let lane = |id: &str, v: f32| {
        json!({"chain":1,"slot":-1,"target":3,"pluginParamId":id,
        "points":[{"beat":0,"value":v}]})
    };
    let track = json!({"automation":[lane("transpose",0.25), lane("lfopitch",0.75)]});
    let plain = sampler.tail_frames();
    assert!(plain > 1024);
    sampler.reserve_automation_tail(&track, Some(0));
    assert_eq!(plain, sampler.tail_frames());
    sampler.reserve_automation_tail(&track, Some(1));
    let bound = sampler.tail_frames();
    assert!(bound >= 4 * (plain - 1));
    controls(&mut sampler, &[(2, 0.25), (34, 0.75)]);
    assert_eq!(sampler.tail_frames(), bound);
}

#[test]
fn merged_cc64_releases_when_a_different_channel_lifts_the_last_pedal() {
    for kind in [2, 16] {
        let mut routed = prepare(kind, &defaults(kind));
        let mut direct = prepare(kind, &defaults(kind));
        let down = support::pedal(10, 127);
        let mut overlap = support::pedal(12, 127);
        overlap.channel = 2;
        let up = support::pedal(256, 0);
        let mut last = up;
        last.channel = 2;
        let mut a = [[0.; 2]; 2048];
        let mut b = a;
        no_allocations(|| {
            let on = note(0, 69, 127);
            let off = note(120, 69, 0);
            routed.process(
                &mut a,
                &[on, down, overlap, off, support::pedal(150, 0), last],
            );
            direct.process(&mut b, &[on, down, off, up]);
        });
        assert!(a == b, "kind {kind} held after the last pedal went up");
    }
}

#[test]
fn keys_pedal_and_cc64_handoff_on_one_boundary_keeps_the_damper_open() {
    let mut k = prepare(16, &defaults(16));
    let mut reference = prepare(16, &defaults(16));
    let mut a = [[0.; 2]; 1024];
    let mut b = a;
    no_allocations(|| {
        for instrument in [&mut k, &mut reference] {
            instrument.set_automated_parameter(13, 1.);
            instrument.process(&mut a, &[note(0, 69, 127), note(512, 69, 0)]);
        }
        k.set_automated_parameter(13, 0.);
        k.process(&mut a, &[support::pedal(0, 127)]);
        reference.process(&mut b, &[]);
        assert!(a == b);
        k.process(&mut a, &[support::pedal(0, 0)]);
        reference.set_automated_parameter(13, 0.);
        reference.process(&mut b, &[]);
        assert!(a == b);
    });
}

#[test]
fn drum_sampler_remembers_a_held_back_key_up_until_loop_or_mono_takes_over() {
    for (index, value) in [(7, 0.5), (17, 0.5)] {
        let mut pad = sampler();
        pad.enable_sampler_pad();
        let mut normal = sampler();
        let events = [note(0, 60, 127), note(256, 60, 0)];
        let mut pcm = [[0.; 2]; 512];
        no_allocations(|| {
            pad.process(&mut pcm, &events);
            assert_eq!(pad.active_voices(), Some(1));
            normal.process(&mut pcm, &events);
            assert_eq!(normal.active_voices(), Some(0));
            pad.set_automated_parameter(index, value);
            pad.process(&mut pcm, &[]);
            assert_eq!(pad.active_voices(), Some(0));
            pad.process(&mut pcm, &[note(0, 60, 127)]);
            assert_eq!(pad.active_voices(), Some(1));
            pad.process(&mut pcm, &[note(0, 60, 0)]);
            assert_eq!(pad.active_voices(), Some(0));
        });
    }
}

#[test]
fn keys_macro_tail_combines_pedal_decay_age_and_damper_with_saved_values() {
    let mut values = defaults(16);
    values[13] = 1.;
    values[15] = 0.75;
    let keys = prepare(16, &values);
    let plain = keys.tail_frames();
    let mut bounds = ndms_instruments::AutomationBounds::from([(4, [0., 1.])]);
    values[4] = 1.;
    assert_eq!(
        keys.tail_frames_with_automation(&bounds),
        prepare(16, &values).tail_frames()
    );
    bounds.insert(13, [0.; 2]);
    bounds.insert(11, [0., 1.]);
    values[13] = 0.;
    values[11] = 0.;
    assert_eq!(
        keys.tail_frames_with_automation(&bounds),
        prepare(16, &values).tail_frames()
    );
    assert_eq!(keys.tail_frames(), plain);
}

#[test]
fn sampler_macro_tail_follows_pitch_until_a_loop_needs_the_envelope() {
    let mut pad = sampler();
    pad.enable_sampler_pad_at(60);
    let mut bounds = ndms_instruments::AutomationBounds::from([(2, [0., 0.5])]);
    assert_eq!(pad.tail_frames_with_automation(&bounds), 4 * 3072);
    assert_eq!(pad.tail_frames(), 3072);
    bounds.insert(7, [0.5; 2]);
    bounds.insert(13, [0., 1.]);
    let mut gated = sampler();
    gated.set_automated_parameter(13, 1.);
    assert_eq!(
        pad.tail_frames_with_automation(&bounds),
        gated.tail_frames()
    );
    assert_eq!(pad.tail_frames(), 3072);
}
