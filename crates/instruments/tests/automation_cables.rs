// SPDX-License-Identifier: AGPL-3.0-only

#[path = "physical/support.rs"]
#[allow(dead_code)]
mod support;

use ndms_instruments::{
    Instrument, REGISTRATIONS, automation_release_frames, named_automation_parameter,
    supports_live_parameter,
};
use ndms_project::ProjectDocument;
use serde_json::json;
use support::{RATE, data, no_allocations, note};

fn prepared(kind: i32, edits: &[(usize, f32)]) -> Instrument {
    let row = REGISTRATIONS.iter().find(|r| r.kind == kind).unwrap();
    let mut values: Vec<_> = row.parameters.iter().map(|p| p.default).collect();
    for &(index, value) in edits {
        values[index] = value;
    }
    Instrument::prepare_with_state(
        &ProjectDocument::new(),
        &json!({"kind":kind}),
        Some(&data(values)),
        RATE,
    )
    .unwrap()
}

fn check_ids(kind: i32, ids: &str) {
    let row = REGISTRATIONS.iter().find(|r| r.kind == kind).unwrap();
    assert_eq!(row.parameters.len(), ids.split_whitespace().count());
    for (index, id) in ids.split_whitespace().enumerate() {
        assert_eq!(named_automation_parameter(kind, index), Some(id), "{index}");
        assert!(supports_live_parameter(kind, index), "{id}");
    }
    assert_eq!(named_automation_parameter(kind, row.parameters.len()), None);
    assert!(!supports_live_parameter(kind, row.parameters.len()));
}

#[test]
fn pendulum_exposes_all_native_ids_in_state_order() {
    check_ids(
        8,
        "balls rate sync division freerate motion quantize chordsort spread notelen
        tone attack release detune volume wave bright fm decay panspread humanize hold firstnote
        root scalemode reset",
    );
}

#[test]
fn pendulum_gate_is_sampled_at_strike_but_release_follows_the_lane() {
    let mut active = prepared(8, &[(6, 0.), (9, 0.), (12, 0.)]);
    let mut reference = prepared(8, &[(6, 0.), (9, 0.), (12, 0.)]);
    let mut a = [[0.; 2]; 127];
    let mut b = a;
    no_allocations(|| {
        let strike = [note(0, 63, 112), note(1, 63, 0)];
        active.process(&mut a, &strike);
        reference.process(&mut b, &strike);
        active.set_automated_parameter(9, 1.);
        for _ in 0..19 {
            active.process(&mut a, &[]);
            reference.process(&mut b, &[]);
            assert_eq!(a, b);
        }
        active.set_automated_parameter(12, 1.);
        for _ in 0..10 {
            active.process(&mut a, &[]);
            reference.process(&mut b, &[]);
        }
        assert_eq!(reference.active_voices(), Some(0));
        assert!(a.iter().flatten().any(|s| s.abs() > 0.001));
        active.set_automated_parameter(12, 0.);
        for _ in 0..9 {
            active.process(&mut a, &[]);
        }
        assert_eq!(active.active_voices(), Some(0));
        active.process(&mut a, &strike);
        for _ in 0..32 {
            active.process(&mut a, &[]);
        }
        assert!(a.iter().flatten().any(|s| s.abs() > 0.001));
    });
}

#[test]
fn pendulum_lane_tail_covers_both_gate_and_release() {
    for (index, other) in [(9, 12), (12, 9)] {
        for peak in [0., 0.5, 1.] {
            let saved = prepared(8, &[(index, peak), (other, 1.)]);
            assert!(automation_release_frames(8, index, peak, RATE.into()) >= saved.tail_frames());
        }
    }
    assert_eq!(automation_release_frames(8, 15, 1., RATE.into()), 0);
}

#[test]
fn consort_repatches_held_audio_and_restores_the_normal_input() {
    // With 1x sampling and no feedback, the ladder keeps running behind a patched VCA.
    let mut dry = prepared(15, &[(6, 0.)]);
    let mut live = prepared(15, &[(6, 0.)]);
    let mut a = [[0.; 2]; 79];
    let mut b = a;
    no_allocations(|| {
        live.process(&mut a, &[note(0, 62, 99)]);
        dry.process(&mut b, &[note(0, 62, 99)]);
        for slot in 0..12 {
            let src = 109 + slot * 3;
            live.set_automated_parameter(src + 2, 0.5);
            live.set_automated_parameter(src + 1, 15. / 63.);
            live.process(&mut a, &[]);
            dry.process(&mut b, &[]);
            assert_eq!(a, b);
            // A connected cable with zero depth must still open the normalled input.
            live.set_automated_parameter(src, 15. / 63.);
            live.process(&mut a, &[]);
            dry.process(&mut b, &[]);
            assert_eq!(a, [[0.; 2]; 79], "slot {slot}");
            assert!(b.iter().flatten().any(|s| s.abs() > 0.001));
            live.set_automated_parameter(src + 2, 1.);
            live.process(&mut a, &[]);
            dry.process(&mut b, &[]);
            assert!(a.iter().flatten().all(|s| *s > 0.));
            // Unused jack IDs during a ramp must not route a signal or corrupt the next patch.
            live.set_automated_parameter(src, 1.);
            live.process(&mut a, &[]);
            dry.process(&mut b, &[]);
            assert_eq!(a, b);
            live.set_automated_parameter(src, 14. / 63.);
            live.process(&mut a, &[]);
            dry.process(&mut b, &[]);
            assert!(a.iter().flatten().all(|s| *s > 0.));
            live.set_automated_parameter(src + 1, 0.);
            live.process(&mut a, &[]);
            dry.process(&mut b, &[]);
            assert_eq!(a, b);
        }
    });
}

// Nota loads a cable with a jack number past its panel and leaves it out
// (`ConsortDsp.cpp:69-70`).
#[test]
fn consort_opens_a_patch_whose_cable_names_no_jack() {
    let mut plain = prepared(15, &[]);
    let mut reference = [[0.; 2]; 512];
    plain.process(&mut reference, &[note(0, 62, 99)]);
    assert!(reference.iter().flatten().any(|s| s.abs() > 0.001));
    for jacks in [[(109, 1.), (110, 15. / 63.)], [(109, 14. / 63.), (110, 1.)]] {
        let mut patched = prepared(15, &jacks);
        let mut block = [[0.; 2]; 512];
        patched.process(&mut block, &[note(0, 62, 99)]);
        assert_eq!(block, reference);
    }
}

#[test]
fn consort_keeps_shared_jacks_until_the_last_unplug_and_moves_a_cable_to_delay() {
    let mut live = prepared(
        15,
        &[(6, 0.), (61, 0.), (62, 0.5), (63, 0.), (65, 0.), (66, 1.)],
    );
    let mut dry = prepared(15, &[(6, 0.)]);
    let mut a = [[0.; 2]; 1024];
    let mut b = a;
    no_allocations(|| {
        live.process(&mut a, &[note(0, 62, 99)]);
        dry.process(&mut b, &[note(0, 62, 99)]);
        assert_eq!(a, b);
        for src in [109, 142] {
            live.set_automated_parameter(src, 14. / 63.);
            live.set_automated_parameter(src + 1, 15. / 63.);
            live.set_automated_parameter(src + 2, 0.5);
        }
        live.process(&mut a[..1], &[]);
        dry.process(&mut b[..1], &[]);
        live.set_automated_parameter(109, 0.);
        live.process(&mut a[1..65], &[]);
        dry.process(&mut b[1..65], &[]);
        assert_eq!(a[..65], [[0.; 2]; 65]);
        live.set_automated_parameter(143, 18. / 63.);
        live.set_automated_parameter(144, 1.);
        live.process(&mut a[..256], &[]);
        dry.process(&mut b[..256], &[]);
        // The dry prefix is already in the line. The first echo cannot come from new audio.
        assert!(
            a[..256]
                .iter()
                .zip(&b)
                .any(|(l, r)| (l[0] - r[0]).abs() > 0.001)
        );
        live.set_automated_parameter(142, 0.);
        live.process(&mut a, &[]);
        dry.process(&mut b, &[]);
        assert_eq!(a, b);
    });
}

#[test]
fn consort_smooths_gain_in_the_output_domain_across_blocks() {
    let mut live = prepared(15, &[]);
    let mut dry = prepared(15, &[]);
    let mut a = [[0.; 2]; 4096];
    let mut b = a;
    no_allocations(|| {
        live.process(&mut a[..513], &[note(0, 62, 127)]);
        dry.process(&mut b[..513], &[note(0, 62, 127)]);
        live.set_automated_parameter(5, 0.);
        for block in a.chunks_mut(37) {
            live.process(block, &[]);
        }
        dry.process(&mut b, &[]);
        let mut gain = 4.0 * 0.6_f32 * 0.6;
        let initial = gain;
        let slew = 1. - (-1. / (0.02 * f64::from(RATE))).exp() as f32;
        for (frame, reference) in a.iter().zip(b) {
            gain -= gain * slew;
            for (x, y) in frame.iter().zip(reference) {
                assert!((x - y * gain / initial).abs() < 2e-6);
            }
        }
        assert!(a[3800..].iter().flatten().any(|s| s.abs() > 1e-4));
    });
}

#[test]
fn consort_live_oscillators_and_expression_affect_an_existing_note() {
    for index in [
        1, 2, 3, 4, 6, 10, 11, 15, 16, 17, 18, 19, 21, 22, 23, 25, 26, 28, 29, 37, 38, 39, 45, 54,
        56, 60,
    ] {
        let setup = [(1, 0.64), (3, 0.25), (16, 1.), (35, 0.15), (57, 0.75)];
        let mut live = prepared(15, &setup);
        let mut dry = prepared(15, &setup);
        let mut a = [[0.; 2]; 2048];
        let mut b = a;
        for synth in [&mut live, &mut dry] {
            synth.set_transport(0., 4096., true);
        }
        no_allocations(|| {
            live.process(&mut a, &[note(0, 64, 91)]);
            dry.process(&mut b, &[note(0, 64, 91)]);
            assert_eq!(a, b);
            live.set_automated_parameter(index, if matches!(index, 10 | 16) { 0. } else { 1. });
            live.process(&mut a, &[]);
            dry.process(&mut b, &[]);
            assert!(a.iter().flatten().all(|s| s.is_finite()));
            assert!(
                a.iter()
                    .flatten()
                    .zip(b.iter().flatten())
                    .any(|(x, y)| (x - y).abs() > 1e-5),
                "control {index}"
            );
        });
    }
}

#[test]
fn consort_reset_ends_the_bend_and_pressure_but_keeps_the_mod_wheel() {
    use ndms_midi::MidiEventKind;
    use support::event;
    let mut live = prepared(15, &[]);
    let mut expected = prepared(15, &[(1, 0.62), (2, 0.31), (3, 0.11), (16, 1.)]);
    let mut a = [[0.; 2]; 512];
    let mut b = a;
    for (idx, value) in [(1, 0.62), (2, 0.31), (3, 0.11), (16, 1.)] {
        live.set_automated_parameter(idx, value);
    }
    live.process(
        &mut a,
        &[
            note(0, 63, 104),
            event(7, MidiEventKind::PitchBend { value: 15000 }),
            event(
                11,
                MidiEventKind::ControlChange {
                    controller: 1,
                    value: 127,
                },
            ),
            event(23, MidiEventKind::ChannelPressure { value: 100 }),
        ],
    );
    expected.process(&mut b, &[note(0, 63, 104)]);
    assert_ne!(a, b);
    // CC1 wrote the control (Consort.cpp:132-136). The others are expression.
    let mut expected = prepared(15, &[(1, 0.62), (2, 1.0), (3, 0.11), (16, 1.)]);
    expected.process(&mut b, &[note(0, 63, 104)]);
    live.reset();
    live.process(&mut a, &[note(0, 63, 104)]);
    assert_eq!(a, b);
}

#[test]
fn consort_updates_a_shaped_sustain_and_releases_a_running_voice() {
    let mut live = prepared(15, &[(51, 0.), (52, 0.22), (53, 1.), (150, 0.)]);
    let observer = live.observe_synth_scope().unwrap();
    let mut scope = [0.; 29];
    let mut audio = [[0.; 2]; 512];
    no_allocations(|| {
        live.process(&mut audio, &[note(0, 62, 127)]);
        observer.read(&mut scope);
        assert!((scope[11] - 0.22).abs() < 0.001);
        live.set_automated_parameter(52, 0.9);
        live.process(&mut audio, &[]);
        observer.read(&mut scope);
        assert!((scope[11] - 0.9).abs() < 0.001);
        live.process(&mut audio, &[note(0, 62, 0)]);
        assert_eq!(live.active_voices(), Some(1));
        live.set_automated_parameter(149, 0.71);
        live.set_automated_parameter(53, 0.);
        live.process(&mut audio, &[]);
        assert_eq!(live.active_voices(), Some(0));
    });
}

#[test]
fn consort_live_delay_uses_the_dry_history_and_slews_the_time() {
    let settings = [(61, 0.), (62, 0.5), (63, 0.), (65, 0.), (66, 1.)];
    let mut live = prepared(15, &settings);
    let mut dry = prepared(15, &settings);
    let observer = live.observe_synth_scope().unwrap();
    let mut scope = [0.; 29];
    let mut a = [[0.; 2]; 1024];
    let mut b = a;
    no_allocations(|| {
        live.process(&mut a, &[note(0, 62, 127)]);
        dry.process(&mut b, &[note(0, 62, 127)]);
        assert_eq!(a, b);
        live.set_automated_parameter(64, 1.);
        live.process(&mut a[..256], &[]);
        dry.process(&mut b[..256], &[]);
        assert!(
            a[..256]
                .iter()
                .zip(&b)
                .any(|(x, y)| (x[0] - y[0]).abs() > 0.001)
        );
        live.set_automated_parameter(61, 1.);
        live.set_automated_parameter(62, 0.75);
        live.process(&mut a, &[]);
        observer.read(&mut scope);
        assert!(scope[22] > 20. && scope[22] < 1500.);
        assert!(scope[23] > scope[22] && scope[23] < 1750.);
    });
}

#[test]
fn consort_tails_account_for_automated_envelopes_and_delay_jacks() {
    let mut live = prepared(15, &[]);
    for (i, value) in [
        (53, 0.9),
        (148, 0.8),
        (149, 0.2),
        (150, 0.),
        (64, 1.),
        (63, 0.97),
        (142, 14. / 63.),
        (143, 17. / 63.),
    ] {
        live.set_automated_parameter(i, value);
        assert!(
            automation_release_frames(15, i, value, RATE.into()) >= live.tail_frames(),
            "{i}"
        );
    }
    let expected = prepared(
        15,
        &[
            (53, 0.9),
            (148, 0.8),
            (149, 0.2),
            (150, 0.),
            (64, 1.),
            (63, 0.97),
            (142, 14. / 63.),
            (143, 17. / 63.),
        ],
    );
    assert_eq!(live.tail_frames(), expected.tail_frames());
    assert!(live.tail_frames() > 60 * u64::from(RATE));
    assert_eq!(
        automation_release_frames(15, 110, 10. / 63., RATE.into()),
        0
    );
}

#[test]
fn consort_exposes_all_native_ids_in_state_order() {
    let mut ids = String::from(
        "tune bend modwheel aftertouch bendrange volume oversample
        voicemode truepoly multitrig unison drift glide glidetype glidegated velvca atcut
        o1oct o1wave o2oct o2freq o2wave o2sync o3oct o3freq o3wave o4oct o4freq o4wave o4sync
        pw mix1 mix2 mix3 mix4 mixnoise mixext noisecolor mixdrive filtmode cutoff reso
        spacing fenvamt kbdtrk basscomp fattack fdecay fsustain frelease aattack adecay
        asustain arelease lfowave lforate lfosync lfopitch lfocut lfopwm lfodest dlytime
        dlyspacing dlyfb dlymix dlyping dlydigital seqmode seqrate seqswing seqorder seqlatch
        seqlen seqratchet arpoct",
    );
    for prefix in ["st", "sp"] {
        for slot in 1..=16 {
            ids.push_str(&format!(" {prefix}{slot}"));
        }
    }
    ids.push_str(" atten1 atten2");
    for slot in 1..=12 {
        ids.push_str(&format!(" c{slot}src c{slot}dst c{slot}amt"));
    }
    ids.push_str(" fdcurve frcurve fenvexp adcurve arcurve aenvexp");
    check_ids(15, &ids);
}

#[test]
fn consort_voice_changes_release_the_old_gate_and_use_new_slots_for_new_notes() {
    let mut live = prepared(15, &[(53, 0.)]);
    let scope = live.observe_synth_scope().unwrap();
    let mut read = [0.; 29];
    let mut output = [[0.; 2]; 768];
    let mut held = [0; 4];
    no_allocations(|| {
        live.process(&mut output, &[note(0, 63, 110)]);
        live.set_automated_parameter(7, 0.5);
        live.process(&mut output[..73], &[]);
        scope.read(&mut read);
        assert_eq!(read[0], 1.);
        assert_eq!(read[12..16], [-1.; 4]);
        assert!(output[..73].iter().flatten().any(|v| v.abs() > 1e-5));
        live.process(&mut output, &[]);
        assert_eq!(live.active_voices(), Some(0));
        assert_eq!(live.held_notes(&mut held), 1);
        assert_eq!(held[0], 63);
        live.set_automated_parameter(8, 1.);
        live.process(&mut output, &[note(0, 63, 0), note(0, 63, 110)]);
        scope.read(&mut read);
        assert_eq!(read[0], 3.);
        assert_eq!(read[12..16], [63., -1., -1., -1.]);
        live.set_automated_parameter(7, 0.);
        live.process(&mut output, &[]);
        assert_eq!(live.active_voices(), Some(1));
        live.set_automated_parameter(67, 0.5);
        live.process(&mut output, &[]);
        assert_eq!(live.active_voices(), Some(0));
    });
}

#[test]
fn consort_reads_step_edits_at_the_next_grid_and_drops_the_latch() {
    let mut live = prepared(15, &[(67, 0.5), (68, 1.), (71, 1.), (53, 0.)]);
    let scope = live.observe_synth_scope().unwrap();
    let mut read = [0.; 29];
    let mut audio = [[0.; 2]; 1024];
    live.set_transport(0., 4096., true);
    no_allocations(|| {
        live.process(&mut audio[..129], &[note(0, 62, 105), note(11, 62, 0)]);
        live.set_automated_parameter(92, 0.5);
        live.set_automated_parameter(76, 1. / 3.);
        live.set_automated_parameter(73, 1.);
        live.set_automated_parameter(77, 1.);
        live.process(&mut audio[129..512], &[]);
        scope.read(&mut read);
        assert_eq!(read[7], 0.);
        assert_eq!(read[24], -1.);
        live.process(&mut audio[..1], &[]);
        scope.read(&mut read);
        assert_eq!(read[7], 1.);
        assert_eq!(read[24], 62.);
        live.process(&mut audio[..64], &[]);
        scope.read(&mut read);
        assert_eq!(read[24], -1.);
        live.process(&mut audio[..64], &[]);
        scope.read(&mut read);
        assert_eq!(read[24], 62.);
        live.process(&mut audio[..384], &[]);
        scope.read(&mut read);
        assert_eq!(read[7], 2.);
        assert_eq!(read[24], -1.);
        live.set_automated_parameter(71, 0.);
        live.process(&mut audio, &[]);
        scope.read(&mut read);
        assert_eq!(read[7], -1.);
        assert_eq!(live.active_voices(), Some(0));
    });
}

#[test]
fn consort_swing_ends_an_expired_ratchet_on_the_same_frame() {
    let mut live = prepared(15, &[(67, 0.5), (68, 1.), (76, 1. / 3.), (92, 0.5)]);
    let scope = live.observe_synth_scope().unwrap();
    let mut read = [0.; 29];
    let mut audio = [[0.; 2]; 769];
    live.set_transport(0., 4096., true);
    live.process(&mut audio[..692], &[note(0, 62, 127)]);
    live.set_automated_parameter(69, 0.73);
    live.process(&mut audio[692..], &[]);
    scope.read(&mut read);
    assert_eq!(read[7], 1.);
    assert_eq!(read[24], -1.);
}

#[test]
fn consort_global_delay_reads_the_focus_voice_at_each_native_span() {
    let digital = [(50, 0.5), (61, 0.), (62, 0.5), (63, 0.), (65, 0.), (66, 1.)];
    let mut dry = prepared(15, &digital);
    let mut wet = prepared(15, &digital);
    let mut live = prepared(15, &digital);
    let scope = live.observe_synth_scope().unwrap();
    let mut read = [0.; 29];
    let mut a = [[0.; 2]; 1024];
    let mut b = a;
    let mut c = a;
    no_allocations(|| {
        wet.set_automated_parameter(64, 1.);
        for synth in [&mut dry, &mut wet, &mut live] {
            synth.process(&mut a, &[note(0, 62, 110)]);
        }
        live.set_automated_parameter(109, 3. / 63.);
        live.set_automated_parameter(110, 18. / 63.);
        live.set_automated_parameter(111, 1.);
        for n in [64, 37, 64] {
            scope.read(&mut read);
            let depth = read[11];
            dry.process(&mut a[..n], &[]);
            wet.process(&mut b[..n], &[]);
            live.process(&mut c[..n], &[]);
            assert!(
                a[..n]
                    .iter()
                    .zip(&b)
                    .any(|(x, y)| (x[0] - y[0]).abs() > 0.001)
            );
            for i in 0..n {
                let expected = a[i][0] + depth * (b[i][0] - a[i][0]);
                assert!((expected - c[i][0]).abs() < 2e-6, "sample {i}");
            }
        }
    });
}

#[test]
fn consort_reentering_a_release_curve_starts_from_the_current_level() {
    let mut synth = prepared(15, &[(53, 0.5), (149, 0.35)]);
    let scope = synth.observe_synth_scope().unwrap();
    let mut read = [0.; 29];
    let mut a = [[0.; 2]; 513];
    synth.process(&mut a, &[note(0, 62, 127)]);
    synth.process(&mut a[..411], &[note(0, 62, 0)]);
    synth.set_automated_parameter(149, 0.5);
    synth.process(&mut a[..313], &[]);
    scope.read(&mut read);
    let before = read[11];
    synth.set_automated_parameter(149, 0.3);
    synth.process(&mut a[..1], &[]);
    scope.read(&mut read);
    assert!(before > 0.1 && read[11] < before && before - read[11] < 0.001);
}

#[test]
fn consort_full_release_tail_ends_at_digital_silence() {
    let mut synth = prepared(15, &[(53, 0.)]);
    let mut pcm = vec![[0.; 2]; synth.tail_frames() as usize + 513];
    synth.process(&mut pcm, &[note(0, 62, 127), note(513, 62, 0)]);
    assert!(pcm[513..540].iter().flatten().any(|s| s.abs() > 0.001));
    assert_eq!(pcm.last(), Some(&[0.; 2]));
}

#[test]
fn consort_sync_uses_the_lane_division_from_the_first_span_after_transport() {
    let mut synth = prepared(15, &[]);
    let scope = synth.observe_synth_scope().unwrap();
    synth.set_transport(1.125, 4096., true);
    synth.set_automated_parameter(55, 9. / 13.);
    synth.set_automated_parameter(56, 1.);
    let mut read = [0.; 29];
    synth.process(&mut [[0.; 2]; 1], &[note(0, 62, 107)]);
    scope.read(&mut read);
    assert!((read[9] - 1.).abs() < 1e-6);
    synth.process(&mut [[0.; 2]; 512], &[]);
    scope.read(&mut read);
    assert!(read[9].abs() < 1e-6);
}

#[test]
fn consort_a_clock_pulse_finishes_after_the_sequencer_is_switched_off() {
    let mut synth = prepared(
        15,
        &[
            (6, 0.),
            (67, 0.5),
            (109, 12. / 63.),
            (110, 15. / 63.),
            (111, 1.),
        ],
    );
    let mut pcm = [[0.; 2]; 512];
    synth.process(&mut pcm[..113], &[note(0, 62, 107)]);
    synth.set_automated_parameter(67, 0.);
    synth.process(&mut pcm[113..], &[]);
    // A 5 ms clock pulse sent to VCA audio finishes at sample 240 at 48 kHz.
    assert!(pcm[113..240].iter().all(|s| s[0].abs() > 0.001));
    assert!(pcm[240..].iter().all(|s| s[0] == 0.));
}
