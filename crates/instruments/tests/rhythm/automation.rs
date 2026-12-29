// SPDX-License-Identifier: AGPL-3.0-only

use super::{PADS, STATE, allocator::assert_no_heap, new, note};
use ndms_instruments::{
    Instrument, REGISTRATIONS, named_automation_parameter, supports_live_parameter,
    with_parameter_value,
};
use serde_json::{Value, json};

fn render<const N: usize>(device: &mut Instrument, pitch: Option<u8>) -> [[f32; 2]; N] {
    let mut audio = [[0.; 2]; N];
    let event = pitch.map(|pitch| note(0, pitch));
    device.process(&mut audio, event.as_slice());
    audio
}

#[test]
fn pad_controls_match_native_state_and_keep_the_playing_voice() {
    let params = REGISTRATIONS
        .iter()
        .find(|r| r.kind == 12)
        .unwrap()
        .parameters;
    for (pad, pitch) in PADS.into_iter().enumerate() {
        for knob in 0..7 {
            let i = pad * 7 + knob;
            let id = params[i].id;
            let value = 0.93;
            let edited = with_parameter_value(12, Some(STATE), i, value).unwrap();
            let prepare = |state| new(Some(state), Value::Null, 48000).unwrap();
            let mut active = prepare(STATE);
            let mut unchanged = prepare(STATE);
            let mut reference = prepare(&edited);
            assert_no_heap(|| {
                assert_eq!(
                    render::<73>(&mut active, Some(pitch)),
                    render::<73>(&mut unchanged, Some(pitch))
                );
                active.set_automated_parameter(i, value);
                let changed = render::<1536>(&mut active, None);
                let original = render::<1536>(&mut unchanged, None);
                // Several native synth models ignore Punch or Tone.
                let used = match knob {
                    2 => matches!(pad, 0 | 1 | 6 | 7),
                    3 => matches!(pad, 1 | 4 | 5 | 7),
                    _ => true,
                };
                assert_eq!(changed != original, used, "{id}");
                assert!(changed.iter().flatten().any(|v| v.abs() > 0.001), "{id}");
                active.reset();
                assert_eq!(
                    render::<512>(&mut active, Some(pitch)),
                    render::<512>(&mut reference, Some(pitch)),
                    "{id}"
                );
            });
            assert_eq!(named_automation_parameter(12, i), Some(id));
            assert!(supports_live_parameter(12, i));
        }
    }
}

#[test]
fn region_edits_latch_at_the_next_hit_including_auditions() {
    for (pad, pitch) in PADS.into_iter().enumerate() {
        let dto = json!([{"voice":pad,"sample":"samples/synthetic.wav"}]);
        let state = with_parameter_value(12, Some(STATE), pad * 7, 0.5).unwrap();
        for (offset, value) in [(0, 0.25), (1, 0.5), (2, 1.)] {
            let i = 60 + pad * 3 + offset;
            let edited = with_parameter_value(12, Some(&state), i, value).unwrap();
            let mut active = new(Some(&state), dto.clone(), 48000).unwrap();
            let actions = active.enable_actions().unwrap();
            let mut unchanged = new(Some(&state), dto.clone(), 48000).unwrap();
            let mut reference = new(Some(&edited), dto.clone(), 48000).unwrap();
            assert_no_heap(|| {
                for drum in [&mut active, &mut unchanged] {
                    render::<32>(drum, Some(pitch));
                }
                active.set_automated_parameter(i, value);
                assert_eq!(
                    render::<256>(&mut active, None),
                    render::<256>(&mut unchanged, None)
                );
                assert!(actions.enqueue(8, pad as i32, ndms_midi::normalized_velocity(91)));
                let audition = render::<256>(&mut active, None);
                assert_ne!(
                    audition,
                    render::<256>(&mut unchanged, Some(pitch)),
                    "{pad} {offset}"
                );
                assert_eq!(audition, render::<256>(&mut reference, Some(pitch)));
            });
            assert!(named_automation_parameter(12, i).is_some());
        }
    }
}

#[test]
fn sequencer_controls_affect_armed_steps_and_glue_bypass_clears_reduction() {
    let mut state = STATE.to_vec();
    let grid = 4 + 95 * 4 + 4;
    state[grid..grid + 1536].fill(0);
    state[grid + 3..grid + 6].copy_from_slice(&[1, 96, 1]);
    let prepare = || new(Some(&state), Value::Null, 48000).unwrap();
    for (i, value) in [(56, 1.), (57, 0.8), (58, 0.), (84, 1.)] {
        let edited = with_parameter_value(12, Some(&state), i, value).unwrap();
        let mut active = prepare();
        let mut reference = new(Some(&edited), Value::Null, 48000).unwrap();
        let mut unchanged = prepare();
        assert_no_heap(|| {
            for drum in [&mut active, &mut reference, &mut unchanged] {
                drum.set_transport(0., 2048., true);
                render::<451>(drum, None);
            }
            active.set_automated_parameter(i, value);
            let changed = render::<512>(&mut active, None);
            assert_ne!(changed, render::<512>(&mut unchanged, None), "{i}");
            assert_eq!(changed, render::<512>(&mut reference, None));
            if i == 56 {
                assert_eq!(changed.iter().position(|f| *f != [0.; 2]), Some(317));
            }
        });
    }
    let mut hot = prepare();
    let mut dry = prepare();
    assert_no_heap(|| {
        hot.set_automated_parameter(84, 1.);
        for drum in [&mut hot, &mut dry] {
            render::<512>(drum, Some(36));
            drum.set_automated_parameter(84, 0.);
            render::<1>(drum, None);
            drum.set_automated_parameter(84, 1.);
        }
        assert_eq!(render::<128>(&mut hot, None), render::<128>(&mut dry, None));
    });
}

fn mapped_kit(maps: &[[u32; 7]]) -> Vec<u8> {
    let mut state = STATE[..STATE.windows(4).position(|t| t == b"RFX1").unwrap()].to_vec();
    state.extend(b"RFX1");
    state.push(2);
    // An unknown bypassed device retains slot zero. Utility is in slot one.
    state.extend(u32::MAX.to_le_bytes());
    state.extend([1, 0, 0, 0, 0]);
    state.extend(4_u32.to_le_bytes());
    state.extend([0, 1, 0, 0, 0]);
    state.extend(0_f32.to_le_bytes());
    state.extend([0; 7 + 4]);
    state.extend(b"RMC1");
    state.extend((maps.len() as u32).to_le_bytes());
    state.extend(maps.iter().flatten().flat_map(|x| x.to_le_bytes()));
    state.extend([0; 32]);
    state
}

#[test]
fn every_macro_applies_all_four_curves_and_reasserts_its_targets() {
    let maps = std::array::from_fn::<_, 8, _>(|i| {
        [
            i as u32,
            i as u32,
            u32::MAX,
            (i * 7 + 5) as u32,
            1_f32.to_bits(),
            0,
            (i % 4) as u32,
        ]
    });
    let kit = mapped_kit(&maps);
    for (i, pitch) in PADS.into_iter().enumerate() {
        let mut active = new(Some(&kit), Value::Null, 48000).unwrap();
        let mut direct = new(Some(&kit), Value::Null, 48000).unwrap();
        let mut dry = new(Some(&kit), Value::Null, 48000).unwrap();
        let level = 1. - [0.25, 0.0625, 0.5, 0.15625][i % 4];
        assert_no_heap(|| {
            for device in [&mut active, &mut direct, &mut dry] {
                render::<73>(device, Some(pitch));
            }
            active.set_automated_parameter(85 + i, 0.25);
            direct.set_automated_parameter(i * 7 + 5, level);
            let pcm = render::<256>(&mut active, None);
            assert_ne!(pcm, render::<256>(&mut dry, None));
            assert_eq!(pcm, render::<256>(&mut direct, None));
            active.set_automated_parameter(i * 7 + 5, 0.);
            active.set_automated_parameter(85 + i, 0.25);
            assert_eq!(
                render::<128>(&mut active, None),
                render::<128>(&mut direct, None)
            );
        });
        assert_eq!(
            named_automation_parameter(12, 85 + i).unwrap(),
            format!("macro{}", i + 1)
        );
        let saved = with_parameter_value(12, Some(&kit), 85 + i, 0.25).unwrap();
        assert_eq!(
            ndms_instruments::parameter_values(12, Some(&saved)).unwrap()[i * 7 + 5],
            level
        );
    }
}

#[test]
fn macro_effects_use_native_units_and_preserve_positions_and_unknown_state() {
    let mut kit = mapped_kit(&[
        [0, 0, 1, 0, 0, 12_f32.to_bits(), 0],
        [0, 0, 1, 0, 0, (-12_f32).to_bits(), 0],
        [0, 0, 1, 15, 0, 1_f32.to_bits(), 0], // Utility latency configuration
        [0, 0, u32::MAX, 93, 0, 1_f32.to_bits(), 0], // cannot target a bank
        [0, 0, u32::MAX, 85, 0, 1_f32.to_bits(), 0],
        [0, 0, u32::MAX, 5, 0, f32::INFINITY.to_bits(), 0],
        [0, 0, 99, 0, 0, 1_f32.to_bits(), 0],
    ]);
    kit.extend(b"RDS1\x03\0\0\0abc\0\0\0\0");
    let mut active = new(Some(&kit), Value::Null, 48000).unwrap();
    let mut dry = new(Some(&kit), Value::Null, 48000).unwrap();
    let mut a = [[0.; 2]; 1024];
    let mut b = a;
    assert_no_heap(|| {
        for drum in [&mut active, &mut dry] {
            render::<128>(drum, Some(36));
        }
        active.set_automated_parameter(85, 0.5);
        a = render(&mut active, None);
        b = render(&mut dry, None);
    });
    assert!(b.iter().flatten().any(|v| v.abs() > 0.01));
    // Utility smooths gain changes with a 5 ms time constant.
    let target = 10_f32.powf(-6. / 20.);
    for (frame, (wet, dry)) in a.iter().zip(b).enumerate() {
        let gain = target + (1. - target) * (-((frame + 1) as f32) / 240.).exp();
        for channel in 0..2 {
            assert!((wet[channel] - dry[channel] * gain).abs() < 1e-5, "{frame}");
        }
    }
    let saved = with_parameter_value(12, Some(&kit), 85, 0.5).unwrap();
    let offset = kit.windows(4).position(|w| w == b"RFX1").unwrap() + 5 + 9 + 9;
    kit[offset..offset + 4].copy_from_slice(&(-6_f32).to_le_bytes());
    kit[344..348].copy_from_slice(&0.5_f32.to_le_bytes());
    assert_eq!(saved, kit);
    let mut restored = new(Some(&saved), Value::Null, 48000).unwrap();
    active.reset();
    assert_eq!(
        render::<512>(&mut active, Some(36)),
        render::<512>(&mut restored, Some(36))
    );
}

#[test]
fn macro_write_extends_short_native_records_without_dropping_trailing_state() {
    let mut kit = mapped_kit(&[
        [7, 0, 1, 1, 0, 1_f32.to_bits(), 0],
        [7, 0, u32::MAX, 5, 0, 1_f32.to_bits(), 0],
    ]);
    kit[3] = b'2';
    kit.drain(4 + 85 * 4..4 + 95 * 4);
    let tag = kit.windows(4).position(|t| t == b"RMC1").unwrap();
    let updated = with_parameter_value(12, Some(&kit), 92, 0.75).unwrap();
    assert!(updated.ends_with(&kit[tag..]));
    let params = ndms_instruments::parameter_values(12, Some(&updated)).unwrap();
    assert_eq!((params[5], params[92]), (0.75, 0.75));
    let at = updated.windows(4).position(|w| w == b"RFX1").unwrap() + 5 + 9 + 5;
    assert_eq!(&updated[at..at + 4], &2_u32.to_le_bytes());
    assert_eq!(&updated[at + 8..at + 12], &0.75_f32.to_le_bytes());
    assert_eq!(
        with_parameter_value(12, Some(&updated), 92, 0.75).unwrap(),
        updated
    );
}

#[test]
fn handoff_restores_authored_targets_even_when_the_macro_knob_did_not_move() {
    use ndms_instruments::compatible_control_edit;
    use ndms_project::ProjectDocument;
    let kit = mapped_kit(&[
        [0, 0, u32::MAX, 5, 0, 1_f32.to_bits(), 0],
        [0, 0, 1, 0, 0, (-12_f32).to_bits(), 0],
    ]);
    let mut old = new(Some(&kit), Value::Null, 48000).unwrap();
    let mut next = new(Some(&kit), Value::Null, 48000).unwrap();
    let mut reference = new(Some(&kit), Value::Null, 48000).unwrap();
    assert_no_heap(|| {
        for drum in [&mut old, &mut reference] {
            drum.set_automated_parameter(85, 1.);
            render::<93>(drum, Some(36));
        }
        reference.set_automated_parameter(85, 0.);
        reference.set_automated_parameter(5, 0.8);
        next.continue_midi_routing_from(&mut old);
        let actual = render::<512>(&mut next, None);
        assert!(actual.iter().flatten().any(|x| x.abs() > 0.01));
        assert_eq!(actual, render::<512>(&mut reference, None));
    });
    let bundle = |state: &[u8]| {
        let (doc, id) = ProjectDocument::new().with_plugin_state(state).unwrap();
        (doc, json!({"kind":12,"state":id}))
    };
    let (before, a) = bundle(&kit);
    let fits = |state: &[u8]| {
        let (after, b) = bundle(state);
        compatible_control_edit(12, (&before, &a), (&after, &b)).unwrap()
    };
    assert!(fits(
        &with_parameter_value(12, Some(&kit), 85, 0.5).unwrap()
    ));
    assert!(fits(&with_parameter_value(12, Some(&kit), 93, 1.).unwrap()));
    for at in [
        4 + 95 * 4 + 4,
        4 + 95 * 4 + 4 + 1536,
        kit.windows(4).position(|w| w == b"RMC1").unwrap() + 8,
    ] {
        let mut other = kit.clone();
        other[at] ^= 1;
        assert!(!fits(&other));
    }
}

#[test]
fn pattern_selection_survives_a_kit_handoff_but_not_a_stop_or_seek() {
    let mut a = new(None, Value::Null, 48000).unwrap();
    let mut b = new(None, Value::Null, 48000).unwrap();
    let scope = b.observe_synth_scope().unwrap();
    let playing_bank = || {
        let mut values = [0.; 21];
        scope.read(&mut values);
        values[1]
    };
    assert_no_heap(|| {
        a.set_automated_parameter(94, 1.);
        a.set_transport(0., 2048., true);
        render::<512>(&mut a, None);
        b.set_automated_parameter(94, 1.);
        b.set_automated_parameter(93, 1.);
        b.continue_rhythm_from(&mut a);
        b.set_transport(0.25, 2048., true);
        render::<512>(&mut b, None);
        assert_eq!(playing_bank(), 0.);
        b.set_transport(1., 2048., true);
        render::<512>(&mut b, None);
        assert_eq!(playing_bank(), 3.);
        b.set_transport(1.25, 2048., false);
        b.set_automated_parameter(93, 1. / 3.);
        b.set_transport(1.25, 2048., true);
        render::<512>(&mut b, None);
        assert_eq!(playing_bank(), 1.);
        b.set_automated_parameter(93, 2. / 3.);
        b.release_for_playback_seek();
        b.set_transport(2., 2048., true);
        render::<512>(&mut b, None);
        assert_eq!(playing_bank(), 2.);
        b.set_automated_parameter(93, 0.);
        b.reset();
        b.set_transport(1., 2048., true);
        render::<128>(&mut b, None);
        assert_eq!(playing_bank(), 0.);
    });
}

#[test]
fn sample_pitch_moves_from_the_current_cursor_and_reset_keeps_the_new_tuning() {
    let dto = json!([{"voice":0,"sample":"samples/synthetic.wav"}]);
    let mut drum = new(None, dto, 48000).unwrap();
    drum.set_automated_parameter(0, 0.5);
    drum.set_automated_parameter(3, 1.);
    let scope = drum.observe_synth_scope().unwrap();
    let cursor = || {
        let mut values = [0.; 21];
        scope.read(&mut values);
        values[13] * 256.
    };
    assert_no_heap(|| {
        render::<32>(&mut drum, Some(36));
        assert_eq!(cursor(), 32.);
        drum.set_automated_parameter(0, 1.);
        let pcm = render::<32>(&mut drum, None);
        assert_eq!(cursor(), 96.);
        assert_eq!(pcm.iter().position(|v| v[0] != 0.), Some(18)); // impulse 68
        drum.reset();
        render::<32>(&mut drum, Some(36));
        assert_eq!(cursor(), 64.);
    });
}

#[test]
fn live_handoff_bounds_the_value_and_midi_velocity_before_rendering() {
    let mut old = new(None, Value::Null, 48000).unwrap();
    let mut next = new(None, Value::Null, 48000).unwrap();
    let mut reference = new(None, Value::Null, 48000).unwrap();
    let hit = |velocity| {
        let mut event = note(0, 36);
        if let ndms_midi::MidiEventKind::NoteOn { velocity: v, .. } = &mut event.kind {
            *v = velocity;
        }
        event
    };
    assert_no_heap(|| {
        assert!(next.continue_parameter_from(&mut old, 5, 2.));
        reference.set_automated_parameter(5, 1.);
        let mut actual = [[0.; 2]; 73];
        let mut expected = actual;
        next.process(&mut actual, &[hit(1.25)]);
        reference.process(&mut expected, &[hit(1.)]);
        assert!(actual == expected);
        assert!(old.continue_parameter_from(&mut next, 59, f32::NAN));
        assert_eq!(
            render::<73>(&mut old, None),
            render::<73>(&mut reference, None)
        );
    });
}
