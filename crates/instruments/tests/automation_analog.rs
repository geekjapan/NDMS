// SPDX-License-Identifier: AGPL-3.0-only

#[path = "physical/support.rs"]
#[allow(dead_code)]
mod support;

use ndms_instruments::{Instrument, REGISTRATIONS, named_automation_parameter};
use ndms_project::ProjectDocument;
use serde_json::json;
use support::{RATE, data, no_allocations, note};

fn parameters(kind: i32) -> &'static [ndms_instruments::Parameter] {
    REGISTRATIONS
        .iter()
        .find(|r| r.kind == kind)
        .unwrap()
        .parameters
}

fn index(kind: i32, id: &str) -> usize {
    parameters(kind).iter().position(|p| p.id == id).unwrap()
}

fn prepared(kind: i32, patch: &[(&str, f32)]) -> Instrument {
    let mut values: Vec<_> = parameters(kind).iter().map(|p| p.default).collect();
    for &(id, value) in patch {
        values[index(kind, id)] = value;
    }
    Instrument::prepare_with_state(
        &ProjectDocument::new(),
        &json!({"kind":kind}),
        Some(&data(values)),
        RATE,
    )
    .unwrap()
}

// Nota ea4778c2, 48 kHz. Change controls off the 64-frame grid, restore the
// patch at 1403 without retriggering, then release the same key at 1799.
fn held_note(kind: i32, edits: &[(&str, f32)], expected: &[(usize, [f32; 2])]) {
    let mut instrument = prepared(kind, &[]);
    let mut pcm = [[0.; 2]; 2560];
    let sidechain = [[0.25; 2]; 2560];
    let key = (kind == 11).then_some(sidechain.as_slice());
    let play = |instrument: &mut Instrument, pcm: &mut [[f32; 2]], events: &[_]| {
        instrument.process_with_key(pcm, events, key);
    };
    no_allocations(|| {
        instrument.set_transport(0., 24000., true);
        play(&mut instrument, &mut pcm[..509], &[note(0, 69, 127)]);
        for &(id, value) in edits {
            instrument.set_automated_parameter(index(kind, id), value);
        }
        play(&mut instrument, &mut pcm[509..1403], &[]);
        for &(id, _) in edits {
            let i = index(kind, id);
            instrument.set_automated_parameter(i, parameters(kind)[i].default);
        }
        play(&mut instrument, &mut pcm[1403..1799], &[]);
        play(&mut instrument, &mut pcm[1799..], &[note(0, 69, 0)]);
    });
    for &(frame, reference) in expected {
        for (sample, target) in pcm[frame].into_iter().zip(reference) {
            assert!(
                (sample - target).abs() < 2e-6,
                "{kind} frame {frame}: {sample} vs {target}"
            );
        }
    }
}

#[test]
fn synth_reconfigures_the_oscillator_stack_and_keeps_both_filter_histories() {
    held_note(
        0,
        &[
            ("wave", 1.),
            ("filtype", 0.67),
            ("octave", 0.75),
            ("unison", 1.),
            ("voicemode", 1.),
        ],
        &[
            (508, [0.013014345; 2]),
            (509, [-0.03202027, -0.049196016]),
            (1103, [-0.02367778, -0.027038107]),
            (1403, [-0.056800913, -0.064897664]),
            (1597, [0.04815674; 2]),
            (1811, [0.038749635; 2]),
        ],
    );
}

#[test]
fn flux_retargets_the_sidechain_immediately_but_advances_motion_on_its_grid() {
    held_note(
        11,
        &[("target", 0.33), ("motrate", 1.)],
        &[
            (508, [-0.006024467, -0.005815196]),
            (509, [-0.006862243, -0.006943851]),
            (512, [-0.0086252075, -0.008578618]),
            (1103, [0.019881727, 0.019738127]),
            (1403, [0.003597574, 0.003877379]),
            (1911, [0.04456119, 0.04524215]),
        ],
    );
}

#[test]
fn flux_pitch_react_tracks_a_pulsed_key_without_phase_drift() {
    let mut flux = prepared(
        11,
        &[
            ("target", 1. / 3.),
            ("env", 1.),
            ("filter", 1.),
            ("listen", 0.86),
            ("vecx", 0.82),
            ("vecy", 0.82),
            ("gain", 1.),
        ],
    );
    let key = std::array::from_fn::<_, 4096, _>(|i| [if i % 1024 < 248 { 0.46 } else { 0.02 }; 2]);
    let mut pcm = [[0.; 2]; 4096];
    no_allocations(|| {
        flux.set_transport(0., 24000., true);
        flux.process_with_key(&mut pcm, &[note(0, 69, 127)], Some(&key));
    });
    // FluxSynth ea4778c2, 48 kHz, pitch modulation after four pulses.
    for (sample, expected) in pcm[4012].into_iter().zip([-0.042986266, 0.035145953]) {
        assert!((sample - expected).abs() < 2e-6, "{sample} vs {expected}");
    }
}

#[test]
fn named_lanes_cover_the_native_sound_controls() {
    for (kind, count) in [(0, 19), (11, 13), (9, 64), (13, 58), (14, 82)] {
        assert_eq!(parameters(kind).len(), count + usize::from(kind == 0));
        for (i, parameter) in parameters(kind).iter().enumerate() {
            assert_eq!(
                named_automation_parameter(kind, i),
                (i < count).then_some(parameter.id)
            );
        }
        assert_eq!(named_automation_parameter(kind, usize::MAX), None);
    }
}

#[test]
fn pentad_changes_oversampling_sync_and_vintage_offsets_without_reseeding_the_note() {
    held_note(
        14,
        &[
            ("oversample", 1.),
            ("oafine", 0.72),
            ("oapulse", 1.),
            ("oasync", 1.),
            ("obsemi", 0.625),
            ("seed", 0.8),
            ("drift", 0.8),
            ("lfosync", 1.),
            ("lfoamt", 0.3),
            ("adcurve", 0.77),
            ("arcurve", 0.2),
            ("aenvexp", 0.),
        ],
        &[
            (508, [-0.14907739; 2]),
            (509, [-1.6386675e-5; 2]),
            (607, [-0.08205973; 2]),
            (1103, [0.12595926; 2]),
            (1402, [-0.108190805; 2]),
            (1403, [-0.00013806355; 2]),
            (1597, [-0.05547992; 2]),
            (2401, [0.056363687; 2]),
        ],
    );
}

#[test]
fn pentad_fades_removed_voices_and_changes_the_stack_only_on_the_next_note() {
    let mut live = prepared(14, &[("polyphony", 1.), ("releaseon", 0.)]);
    let mut pcm = [[0.; 2]; 256];
    let set = |inst: &mut Instrument, id, value| inst.set_automated_parameter(index(14, id), value);
    no_allocations(|| {
        live.process(&mut pcm, &[note(0, 69, 127)]);
        set(&mut live, "unison", 1.);
        live.process(&mut pcm, &[]);
        assert_eq!(live.active_voices(), Some(1));
        live.process(&mut pcm, &[note(0, 62, 127)]);
        assert_eq!(live.active_voices(), Some(6));
        set(&mut live, "polyphony", 0.);
        live.process(&mut pcm[..191], &[]);
        assert_eq!(live.active_voices(), Some(6));
        live.process(&mut pcm[..1], &[]);
        assert_eq!(live.active_voices(), Some(5));
        set(&mut live, "voicemode", 1.);
        for _ in 0..4 {
            live.process(&mut pcm, &[]);
        }
        assert_eq!(live.active_voices(), Some(0));
        live.process(&mut pcm, &[note(0, 57, 127)]);
        assert_eq!(live.active_voices(), Some(1));
        set(&mut live, "voicemode", 0.5);
        live.process(&mut pcm, &[note(0, 60, 127)]);
        assert_eq!(live.active_voices(), Some(5));
    });
}

#[test]
fn pentad_applies_glide_and_voice_allocation_when_five_slots_are_full() {
    // Nota ea4778c2: the first stack occupies all five slots. The next
    // stack either reuses, expands, or fades them according to the lane.
    let render = |change: Option<(&str, f32)>| {
        let mut synth = prepared(14, &[("glide", 0.35), ("glidemode", 0.5), ("unison", 1.)]);
        let mut pcm = [[0.; 2]; 1688];
        no_allocations(|| {
            synth.set_transport(0., 24000., true);
            synth.process(&mut pcm[..509], &[note(0, 69, 127)]);
            if let Some((id, value)) = change {
                synth.set_automated_parameter(index(14, id), value);
            }
            synth.process(&mut pcm[509..1183], &[]);
            synth.process(&mut pcm[1183..], &[note(0, 74, 127)]);
        });
        pcm
    };
    let plain = render(None);
    for (id, value, reference) in [
        ("glide", 0.83, [-0.10378799, -0.05025464]),
        ("glidemode", 0., [-0.034604084, -0.116702095]),
        ("polyphony", 0.83, [-0.07578738, 0.020360813]),
        ("alloc", 0.83, [-0.027636914, -0.014980422]),
    ] {
        let pcm = render(Some((id, value)));
        assert!(pcm[..1183] == plain[..1183], "{id}");
        for (sample, target) in pcm[1301].into_iter().zip(reference) {
            assert!((sample - target).abs() < 2e-6, "{id}");
        }
    }
}

#[test]
fn pentad_automated_release_and_shape_can_restore_the_long_rc_tail() {
    let mut live = prepared(
        14,
        &[
            ("releaseon", 0.),
            ("arelease", 0.68),
            ("arcurve", 0.25),
            ("aenvexp", 0.),
        ],
    );
    let mut saved = prepared(14, &[("arelease", 0.68)]);
    let mut output = [[0.; 2]; 1024];
    let mut expected = output;
    let changes = [("releaseon", 1.), ("arcurve", 0.5), ("aenvexp", 1.)];
    no_allocations(|| {
        for (id, value) in changes {
            live.set_automated_parameter(index(14, id), value);
        }
        let notes = [note(0, 69, 127), note(300, 69, 0)];
        live.process(&mut output, &notes);
        saved.process(&mut expected, &notes);
    });
    assert!(expected == output);
    assert_eq!(live.tail_frames(), saved.tail_frames());
    for (id, value) in changes {
        assert!(
            ndms_instruments::automation_release_frames(14, index(14, id), value, RATE.into())
                >= saved.tail_frames(),
            "{id}"
        );
    }
}

#[test]
fn monolith_switches_mix_sources_and_contours_on_an_existing_note() {
    held_note(
        13,
        &[
            ("unison", 0.4),
            ("o1range", 0.8),
            ("o1wave", 1.),
            ("mix2on", 1.),
            ("basscomp", 1.),
            ("kbd2", 1.),
            ("fenvexp", 1.),
            ("aenvexp", 1.),
        ],
        &[
            (508, [0.11623303; 2]),
            (509, [0.098475345; 2]),
            (607, [-0.3188861; 2]),
            (1402, [-0.48796853; 2]),
            (1403, [-0.4722209; 2]),
            (1597, [0.09437136; 2]),
            (1911, [-0.057502896; 2]),
        ],
    );
}

#[test]
fn monolith_preserves_the_unison_mix_at_full_resonance() {
    // Monolith ea4778c2, 48 kHz. Four voices feed one resonant ladder.
    let mut synth = prepared(
        13,
        &[
            ("cutoff", 0.75),
            ("unison", 0.48),
            ("feedback", 0.81),
            ("emph", 1.),
        ],
    );
    let mut pcm = [[0.; 2]; 128];
    no_allocations(|| synth.process(&mut pcm, &[note(0, 69, 127)]));
    for (frame, expected) in [(64, 0.16171362), (120, -0.2727259), (126, -0.33108005)] {
        assert!(
            (pcm[frame][0] - expected).abs() < 2e-6,
            "frame {frame}: {:?} vs {expected}",
            pcm[frame]
        );
    }
}

#[test]
fn monolith_latches_resonance_and_cutoff_together_every_fifteen_samples() {
    let render = |change: usize| {
        let mut synth = prepared(13, &[]);
        let mut pcm = [[0.; 2]; 768];
        no_allocations(|| {
            synth.process(&mut pcm[..change], &[note(0, 69, 127)]);
            synth.set_automated_parameter(index(13, "emph"), 0.9);
            synth.process(&mut pcm[change..], &[]);
        });
        pcm
    };
    let on_tick = render(510);
    assert!(render(509) == on_tick);
    assert!(render(511) != on_tick);
}

#[test]
fn monolith_sustain_follows_both_knobs_after_decay() {
    let render = |id, value| {
        let mut synth = prepared(13, &[("adecay", 0.), ("fdecay", 0.)]);
        let mut pcm = [[0.; 2]; 1024];
        no_allocations(|| {
            synth.process(&mut pcm[..512], &[note(0, 69, 127)]);
            synth.set_automated_parameter(index(13, id), value);
            synth.process(&mut pcm[512..768], &[]);
            synth.set_automated_parameter(index(13, id), parameters(13)[index(13, id)].default);
            synth.process(&mut pcm[768..], &[]);
        });
        pcm
    };
    let original = render("asustain", 0.85);
    let muted = render("asustain", 0.);
    assert!(original[512..768].iter().any(|s| s[0].abs() > 0.01));
    assert!(muted[512..768].iter().all(|s| *s == [0.; 2]));
    assert!(muted[768..] == original[768..]);
    assert!(render("fsustain", 1.)[512..768] != original[512..768]);
}

#[test]
fn monolith_decay_switch_updates_both_contours_and_preserves_the_release() {
    let decay = index(13, "decayon");
    let mut live = prepared(13, &[("adecay", 0.72)]);
    let mut saved = prepared(13, &[("adecay", 0.72), ("decayon", 1.)]);
    let short = live.tail_frames();
    let mut pcm = [[0.; 2]; 1024];
    let mut reference = pcm;
    no_allocations(|| {
        live.process(&mut pcm, &[note(0, 69, 127)]);
        saved.process(&mut reference, &[note(0, 69, 127)]);
        live.set_automated_parameter(decay, 1.);
        live.process(&mut pcm, &[note(0, 69, 0)]);
        saved.process(&mut reference, &[note(0, 69, 0)]);
    });
    assert!(pcm == reference);
    assert!(pcm[short as usize..].iter().any(|s| s[0].abs() > 0.01));
    assert!(
        ndms_instruments::automation_release_frames(13, decay, 1., RATE.into())
            >= saved.tail_frames()
    );
    live.set_automated_parameter(decay, 0.);
    assert_eq!(live.tail_frames(), short);
    live.process(&mut pcm, &[]);
    assert!(pcm[short as usize..].iter().all(|s| *s == [0.; 2]));
}

#[test]
fn operator_reroutes_and_retunes_a_held_voice_without_resetting_its_envelopes() {
    held_note(
        9,
        &[
            ("algo", 1.),
            ("dcoarse", 0.2),
            ("dwave", 0.34),
            ("filtype", 1.),
            ("denvexp", 1.),
            ("dsemi", 0.75),
            ("bend", 0.625),
            ("bendrange", 1.),
        ],
        &[
            (508, [-0.23178737; 2]),
            (509, [0.02614447; 2]),
            (607, [-0.023472918; 2]),
            (1402, [0.014746204; 2]),
            (1403, [0.06835763; 2]),
            (1597, [0.12539944; 2]),
            (2401, [0.06497125; 2]),
        ],
    );
}

#[test]
fn operator_matches_nota_during_shaped_release_in_serial_fm() {
    // OperatorSynth ea4778c2, 48 kHz. Serial FM amplifies rounding in A's release.
    for (id, value, frame, expected) in [
        ("arcurve", 0.17, 1764, -0.20770274),
        ("aenvexp", 0.83, 1763, -0.19226812),
    ] {
        let mut synth = prepared(
            9,
            &[
                ("alevel", 0.18),
                ("blevel", 0.22),
                ("bend", 0.57),
                ("glide", 0.12),
            ],
        );
        let mut pcm = [[0.; 2]; 1792];
        no_allocations(|| {
            synth.process(&mut pcm[..509], &[note(0, 69, 127)]);
            synth.set_automated_parameter(index(9, id), value);
            synth.process(&mut pcm[509..1183], &[]);
            synth.process(&mut pcm[1183..1688], &[note(0, 74, 127)]);
            synth.process(&mut pcm[1688..], &[note(0, 74, 0)]);
        });
        for sample in pcm[frame] {
            assert!(
                (sample - expected).abs() < 2e-6,
                "{id} frame {frame}: {sample} vs {expected}"
            );
        }
    }
}

#[test]
fn operator_keeps_triangle_feedback_in_phase_when_retuned() {
    // OperatorSynth ea4778c2, 48 kHz. Only A is audible, with full feedback.
    let patch = [
        ("algo", 1.),
        ("feedback", 1.),
        ("alevel", 1.),
        ("awave", 0.33),
        ("asus", 1.),
        ("clevel", 0.),
        ("dlevel", 0.),
    ];
    let mut synth = prepared(9, &patch);
    let mut pcm = [[0.; 2]; 576];
    no_allocations(|| {
        synth.process(&mut pcm[..509], &[note(0, 69, 127)]);
        synth.set_automated_parameter(index(9, "acoarse"), 0.2);
        synth.set_automated_parameter(index(9, "asemi"), 0.75);
        synth.process(&mut pcm[509..], &[]);
    });
    for (frame, expected) in [(508, 0.035079252), (530, 0.014469787), (550, -0.012915988)] {
        assert!(
            (pcm[frame][0] - expected).abs() < 2e-6,
            "frame {frame}: {:?} vs {expected}",
            pcm[frame]
        );
    }
}

#[test]
fn operator_pitch_and_curves_compose_in_either_order_and_follow_an_existing_wheel() {
    use ndms_midi::MidiEventKind;
    let patch = [
        ("dcoarse", 0.27),
        ("dfine", 0.65),
        ("dsemi", 0.25),
        ("bendrange", 1.),
        ("bend", 0.65),
        ("denvexp", 1.),
        ("ddcurve", 1.),
        ("drcurve", 0.0),
        ("mono", 1.),
        ("glide", 0.12),
    ];
    let events = [note(0, 69, 127), note(600, 57, 99), note(1050, 57, 0)];
    let bend = support::event(0, MidiEventKind::PitchBend { value: 9780 });
    let mut reference = prepared(9, &patch);
    let mut expected = [[0.; 2]; 2048];
    reference.process(&mut [], &[bend]);
    reference.process(&mut expected, &events);
    for reverse in [true, false] {
        let mut live = prepared(9, &[]);
        let mut output = [[0.; 2]; 2048];
        live.process(&mut [], &[bend]);
        no_allocations(|| {
            for i in 0..patch.len() {
                let (id, value) = patch[if reverse { patch.len() - 1 - i } else { i }];
                live.set_automated_parameter(index(9, id), value);
            }
            live.process(&mut output, &events);
        });
        assert!(expected.iter().any(|s| s[0].abs() > 0.01));
        assert!(output == expected);
    }
}

#[test]
fn synth_legato_returns_to_the_key_held_in_poly_mode_and_releases_every_voice() {
    let mut synth = prepared(0, &[]);
    let mut pcm = [[0.; 2]; 1024];
    let mode = index(0, "voicemode");
    no_allocations(|| {
        synth.process(&mut pcm, &[note(0, 69, 127)]);
        synth.set_automated_parameter(mode, 1.);
        synth.process(&mut pcm, &[note(0, 62, 127), note(100, 62, 0)]);
        assert!(pcm[900..].iter().any(|s| s[0].abs() > 0.01));
        synth.set_automated_parameter(mode, 0.);
        synth.process(&mut pcm, &[note(0, 60, 127)]);
        synth.set_automated_parameter(mode, 0.5);
        synth.process(&mut pcm, &[note(0, 60, 0), note(10, 69, 0)]);
        assert!(pcm[900..].iter().all(|s| *s == [0.; 2]));
    });
}

#[test]
fn routing_flux_to_space_includes_the_reverb_in_a_dry_patch_tail() {
    let mut flux = prepared(11, &[("space", 0.)]);
    let dry = flux.tail_frames();
    let target = index(11, "target");
    flux.set_automated_parameter(target, 2. / 3.);
    assert_eq!(flux.tail_frames(), dry + u64::from(RATE) * 3);
    assert!(
        ndms_instruments::automation_release_frames(11, target, 2. / 3., RATE.into())
            >= flux.tail_frames()
    );
    flux.set_automated_parameter(target, 1.);
    assert_eq!(flux.tail_frames(), dry);
}
