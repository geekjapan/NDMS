// SPDX-License-Identifier: AGPL-3.0-only

#[path = "physical/support.rs"]
#[allow(dead_code)]
mod support;

use ndms_instruments::{Instrument, REGISTRATIONS};
use ndms_project::ProjectDocument;
use serde_json::json;
use support::{RATE, no_allocations, note};

const FACTORY: &[u8] = include_bytes!("aurora/factory.bin");

fn index(id: &str) -> usize {
    REGISTRATIONS
        .iter()
        .find(|r| r.kind == 5)
        .unwrap()
        .parameters
        .iter()
        .position(|p| p.id == id)
        .unwrap()
}

fn prepare(state: &[u8]) -> Instrument {
    Instrument::prepare_with_state(
        &ProjectDocument::new(),
        &json!({"kind":5}),
        Some(state),
        RATE,
    )
    .unwrap()
}

fn set(device: &mut Instrument, values: &[(&str, f32)]) {
    for &(id, value) in values {
        device.set_automated_parameter(index(id), value);
    }
}

#[test]
fn held_note_matches_nota_across_control_changes() {
    let mut device = prepare(FACTORY);
    let mut pcm = vec![[0.; 2]; 8192];
    device.set_transport(1.5, 24000., true);
    no_allocations(|| {
        device.process(&mut pcm[..513], &[note(0, 69, 127)]);
        set(
            &mut device,
            &[
                ("cutoff", 0.23),
                ("resonance", 0.7),
                ("fil2freq", 0.41),
                ("fil2reso", 0.53),
                ("filseries", 1.),
                ("dcurve", 0.74),
            ],
        );
        device.process(&mut pcm[513..868], &[]);
        set(
            &mut device,
            &[
                ("osc2on", 1.),
                ("osc2level", 0.54),
                ("osc2position", 0.33),
                ("unison", 0.98),
                ("osc1warpmode", 0.25),
                ("lfo2sync", 0.41),
                ("mtx3_2", 0.59),
                ("mtx4_0", 0.56),
                ("lfo1rate", 0.88),
                ("mtx2_3", 0.46),
                ("mtx6_1", 0.61),
                ("modwheel", 0.61),
                ("mac7dest", 1. / 11.),
                ("mac7amt", 0.65),
                ("mac7val", 0.35),
                ("dcurve", 0.5),
            ],
        );
        device.process(&mut pcm[868..1147], &[]);
        set(
            &mut device,
            &[
                ("fxdrive", 0.56),
                ("fxtone", 0.31),
                ("fxchorus", 0.74),
                ("fxreverb", 0.9),
                ("envexp", 1.),
                ("dcurve", 0.41),
                ("bend", 0.53),
                ("bendrange", 0.75),
            ],
        );
        device.process(&mut pcm[1147..1983], &[]);
        set(
            &mut device,
            &[
                ("fxchorusvoices", 1.),
                ("fxdrivemode", 0.5),
                ("fxreverbmode", 0.5),
                ("fxreverbsize", 0.96),
                ("mac7dest", 10. / 11.),
                ("mtx4_0", 0.5),
                ("unispread", 0.),
            ],
        );
        device.process(&mut pcm[1983..2351], &[]);
        set(
            &mut device,
            &[
                ("unispread", 0.73),
                ("fxchoruson", 0.),
                ("fxreverbon", 0.),
                ("mtx3_2", 0.5),
            ],
        );
        device.process(&mut pcm[2351..2794], &[]);
        set(
            &mut device,
            &[
                ("fxchoruson", 1.),
                ("fxreverbon", 1.),
                ("fxdriveon", 0.),
                ("lfo1shape", 1.),
                ("release", 0.46),
            ],
        );
        device.process(&mut pcm[2794..], &[note(0, 69, 0)]);
    });
    // WavetableSynth::render at ea4778c2, 48 kHz, note 69, velocity 1.
    for (frame, expected) in [
        (512, [-0.10431351, 0.03458014]),
        (513, [-0.002659771, 0.0006420865]),
        (527, [-0.14525433, -0.04510757]),
        (528, [-0.1474855, -0.05201472]),
        (632, [-0.065076195, 0.06768744]),
        (867, [0.09362821, 0.099610895]),
        (868, [0.0901837, 0.10008079]),
        (952, [-0.10662379, -0.043279245]),
        (1146, [0.03260474, 0.024280451]),
        (1147, [0.085587315, 0.06499259]),
        (1520, [0.056619264, 0.09866975]),
        (1982, [0.07189163, 0.09425048]),
        (1983, [0.08961124, 0.09268513]),
        (2122, [0.2001789, 0.18213214]),
        (2351, [0.23952825, 0.23952828]),
        (2500, [0.21351309, 0.22823802]),
        (2794, [0.15501021, 0.07434089]),
        (3600, [0.02294349, 0.02182075]),
        (4050, [0.01709345, 0.016365735]),
        (5399, [-0.003134972, -0.003183168]),
        (6500, [0.003926425, 0.003926425]),
        (8191, [0.01933488, 0.01933488]),
    ] {
        for (actual, expected) in pcm[frame].into_iter().zip(expected) {
            assert!(
                (actual - expected).abs() < 2e-6,
                "frame {frame}: {actual} vs {expected}"
            );
        }
    }
}

#[test]
fn mono_switch_preserves_poly_releases_and_forgets_keys_lifted_in_poly() {
    let mut device = prepare(FACTORY);
    let mut pcm = [[0.; 2]; 512];
    set(&mut device, &[("release", 0.)]);
    device.process(&mut pcm, &[note(0, 60, 127), note(0, 65, 127)]);
    set(&mut device, &[("mono", 1.)]);
    device.process(&mut pcm, &[note(0, 65, 0)]);
    assert_eq!(device.active_voices(), Some(1));
    device.process(
        &mut pcm,
        &[note(0, 60, 0), note(1, 69, 127), note(80, 72, 127)],
    );
    assert_eq!(device.active_voices(), Some(1));
    set(&mut device, &[("mono", 0.)]);
    device.process(&mut pcm, &[note(0, 69, 0)]);
    set(&mut device, &[("mono", 1.)]);
    device.process(&mut pcm, &[note(0, 72, 0)]);
    assert_eq!(device.active_voices(), Some(0));
    assert_eq!(pcm.last(), Some(&[0.; 2]));
}

#[test]
fn a_held_pitch_wheel_uses_the_new_range() {
    use ndms_midi::MidiEventKind;
    use support::event;
    let mut device = prepare(FACTORY);
    let mut reference = prepare(FACTORY);
    let mut a = [[0.; 2]; 512];
    let mut b = a;
    let bend = |value| event(0, MidiEventKind::PitchBend { value });
    for synth in [&mut device, &mut reference] {
        synth.process(&mut a, &[note(0, 69, 127), bend(12288)]);
    }
    // The held half-wheel at +/-1 semitone equals a quarter-wheel at +/-2.
    set(&mut device, &[("bendrange", 0.)]);
    device.process(&mut a, &[]);
    reference.process(&mut b, &[bend(10240)]);
    assert_eq!(a, b);
}

fn patch(values: &[(&str, f32)]) -> Vec<u8> {
    let mut state = FACTORY.to_vec();
    for &(id, value) in values {
        let offset = 4 * index(id);
        state[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }
    state
}

#[test]
fn both_lfos_follow_the_song_then_keep_phase_at_the_new_free_rate() {
    for (route, sync, shape, depth, rate) in [
        ("mtx2_2", "lfo1sync", "lfo1shape", "lfo1depth", "lfo1rate"),
        ("mtx3_2", "lfo2sync", "lfo2shape", "lfo2depth", "lfo2rate"),
    ] {
        let mut device = prepare(&patch(&[("position", 0.5), (route, 0.75)]));
        let scope = device.observe_synth_scope().unwrap();
        let position = || {
            let mut values = [0.; 10];
            assert_eq!(scope.read(&mut values), 10);
            values[0]
        };
        device.set_transport(1.125, 24000., true);
        device.process(&mut [[0.; 2]; 600], &[note(0, 69, 127)]);
        set(
            &mut device,
            &[(sync, 3. / 7.), (shape, 1. / 3.), (depth, 0.8)],
        );
        device.process(&mut [[0.; 2]; 600], &[]);
        // One beat per triangle, phase 0.175 and modulation depth 0.4.
        assert!((position() - 0.38).abs() < 1e-6);
        set(&mut device, &[(sync, 0.), (rate, 1.)]);
        device.process(&mut [[0.; 2]; 240], &[]);
        assert!((position() - 0.54).abs() < 1e-6);
        device.set_transport(2., 24000., true);
        device.process(&mut [[0.; 2]; 240], &[]);
        assert!((position() - 0.26).abs() < 1e-6);
    }
}

#[test]
fn matrix_connections_can_all_be_enabled_and_removed_while_playing() {
    let mut synth = prepare(FACTORY);
    let mut reference = prepare(FACTORY);
    let mut one = [[0.; 2]; 256];
    let mut two = one;
    let cells = index("mtx0_0")..=index("mtx7_6");
    let mut state = FACTORY.to_vec();
    for i in cells.clone() {
        state[i * 4..i * 4 + 4].copy_from_slice(&0.51_f32.to_le_bytes());
    }
    let mut connected = prepare(&state);
    no_allocations(|| {
        for i in cells.clone().rev() {
            synth.set_automated_parameter(i, 0.51);
        }
        synth.process(&mut one, &[note(0, 69, 127)]);
        connected.process(&mut two, &[note(0, 69, 127)]);
        assert_eq!(one, two);
        reference.process(&mut two, &[note(0, 69, 127)]);
        assert_ne!(one, two);
        for i in cells.clone() {
            synth.set_automated_parameter(i, 0.5);
        }
        synth.reset();
        synth.process(&mut one, &[note(0, 69, 127)]);
        assert_eq!(one, two);
    });
}

#[test]
fn a_dry_preset_can_open_chorus_and_reverb_during_a_long_release() {
    use ndms_instruments::automation_release_frames;
    let tail = |id, value| automation_release_frames(5, index(id), value, RATE as f64);
    let mut device = prepare(FACTORY);
    let dry = device.tail_frames();
    let mut pcm = vec![[0.; 2]; 32000];
    device.process(&mut pcm[..1501], &[note(0, 69, 127)]);
    set(&mut device, &[("fxchorus", 1.), ("fxchorusrate", 0.72)]);
    assert!(device.tail_frames() > dry);
    assert!(dry + tail("fxchorus", 1.) >= device.tail_frames());
    set(&mut device, &[("fxreverb", 1.), ("release", 1.)]);
    assert!(dry + tail("fxreverb", 1.).max(tail("release", 1.)) >= device.tail_frames());
    assert!(dry + tail("fxreverbon", 1.) >= device.tail_frames());
    set(&mut device, &[("release", 0.)]);
    device.process(&mut pcm[1501..], &[note(0, 69, 0)]);
    assert_eq!(device.active_voices(), Some(0));
    assert!(pcm[28000..].iter().flatten().any(|x| x.abs() > 1e-5));
}

#[test]
fn each_aurora_lane_changes_audio_and_matches_the_saved_setting() {
    use ndms_instruments::{named_automation_parameter, parameter_values, with_parameter_value};
    let mut state = patch(&[
        ("position", 0.31),
        ("osc1warpmode", 0.25),
        ("osc2on", 1.),
        ("osc2level", 0.51),
        ("osc2position", 0.24),
        ("osc2warpmode", 0.25),
        ("routeosc2", 1. / 3.),
        ("sublevel", 0.31),
        ("fil1env", 0.56),
        ("fil1lfo", 0.53),
        ("fil2lfo", 0.54),
        ("fil2env", 0.58),
        ("cutoff", 0.53),
        ("fil2freq", 0.55),
        ("attack", 0.09),
        ("decay", 0.15),
        ("release", 0.43),
        ("env2attack", 0.08),
        ("env2decay", 0.2),
        ("env2release", 0.29),
        ("lfo1rate", 0.89),
        ("lfo2rate", 0.91),
        ("modwheel", 0.6),
        ("mtx6_6", 0.55),
        ("bend", 0.55),
        ("fxdrive", 0.21),
        ("fxtone", 0.4),
        ("fxchorus", 0.35),
        ("fxreverb", 0.6),
    ]);
    for m in 0..8 {
        for (suffix, value) in [("val", 0.18_f32), ("dest", m as f32 / 11.), ("amt", 0.56)] {
            let at = 4 * index(&format!("mac{m}{suffix}"));
            state[at..at + 4].copy_from_slice(&value.to_le_bytes());
        }
    }
    let initial = parameter_values(5, Some(&state)).unwrap();
    let events = [
        note(0, 69, 127),
        note(735, 69, 105),
        note(1800, 69, 0),
        note(1943, 69, 0),
    ];
    let render = |synth: &mut Instrument, pcm: &mut [[f32; 2]]| {
        synth.set_transport(0.31, 24000., true);
        synth.process(pcm, &events);
    };
    let mut plain = vec![[0.; 2]; 4096];
    let mut saved = plain.clone();
    let mut automated = plain.clone();
    render(&mut prepare(&state), &mut plain);
    assert_eq!(initial.len(), 162);
    for (i, &from) in initial.iter().enumerate() {
        let id = named_automation_parameter(5, i).unwrap();
        let value = if from > 0.5 { 0.19 } else { 0.81 };
        let changed = with_parameter_value(5, Some(&state), i, value).unwrap();
        render(&mut prepare(&changed), &mut saved);
        let mut device = prepare(&state);
        no_allocations(|| {
            device.set_automated_parameter(i, value);
            render(&mut device, &mut automated);
        });
        assert!(saved.iter().flatten().all(|x| x.is_finite()), "{id}");
        assert!(saved.iter().zip(&plain).any(|(a, b)| a != b), "silent {id}");
        assert!(saved == automated, "mismatched {id}");
    }
}

#[test]
fn changing_macro_destination_moves_the_modulation_off_the_old_target() {
    let state = patch(&[
        ("osc1warpmode", 0.25),
        ("osc2on", 1.),
        ("osc2level", 0.25),
        ("osc2warpmode", 0.25),
        ("unidetune", 0.25),
        ("mac0amt", 0.625),
    ]);
    let mut macros = prepare(&state);
    let mut direct = prepare(&state);
    let mut a = [[0.; 2]; 257];
    let mut b = a;
    no_allocations(|| {
        macros.process(&mut a, &[note(0, 69, 127)]);
        direct.process(&mut b, &[note(0, 69, 127)]);
        set(&mut macros, &[("mac0val", 0.5)]);
        for (dest, id) in [
            "mtx4_0",
            "warp",
            "mtx4_1",
            "osc2level",
            "mtx4_2",
            "sublevel",
            "mtx4_3",
            "mtx4_4",
            "unidetune",
            "mtx4_5",
            "fxdrive",
            "mtx4_6",
        ]
        .into_iter()
        .enumerate()
        {
            set(&mut macros, &[("mac0dest", dest as f32 / 11.)]);
            let (base, delta) = match id {
                "warp" => (0.5, 0.125),
                "osc2level" | "unidetune" => (0.25, 0.125),
                "sublevel" | "fxdrive" => (0., 0.125),
                _ => (0.5, 0.0625),
            };
            set(&mut direct, &[(id, base + delta)]);
            if id == "warp" {
                set(&mut direct, &[("osc2warp", base + delta)]);
            }
            macros.process(&mut a, &[]);
            direct.process(&mut b, &[]);
            assert!(a == b, "macro destination {dest}");
            set(&mut direct, &[(id, base)]);
            if id == "warp" {
                set(&mut direct, &[("osc2warp", base)]);
            }
        }
    });
}

#[test]
fn custom_tables_survive_bank_automation_and_a_live_patch_edit() {
    use ndms_instruments::with_parameter_value;
    let state = include_bytes!("aurora/custom.bin");
    let edited = with_parameter_value(5, Some(state), index("position"), 0.13).unwrap();
    assert_eq!(edited[FACTORY.len()..], state[FACTORY.len()..]);
    let bundled = |data: &[u8]| {
        let (doc, path) = ProjectDocument::new().with_plugin_state(data).unwrap();
        Instrument::prepare(
            &doc,
            &json!({"type":1,"instrument":{"kind":5,"state":path}}),
            RATE,
        )
        .unwrap()
    };
    let mut original = bundled(state);
    let mut changed = bundled(&edited);
    let mut reference = prepare(state);
    let mut a = [[0.; 2]; 1025];
    let mut b = a;
    no_allocations(|| {
        set(&mut original, &[("table", 1.), ("osc2table", 0.7)]);
        original.process(&mut a, &[note(0, 69, 127)]);
        reference.process(&mut b, &[note(0, 69, 127)]);
        assert!(a == b);
        changed.continue_midi_routing_from(&mut original);
        set(&mut reference, &[("position", 0.13)]);
        changed.process(&mut a, &[note(725, 69, 0)]);
        reference.process(&mut b, &[note(725, 69, 0)]);
        assert!(a == b);
        assert!(a.iter().flatten().any(|x| x.abs() > 0.01));
    });
}
