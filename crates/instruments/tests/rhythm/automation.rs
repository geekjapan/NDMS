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
