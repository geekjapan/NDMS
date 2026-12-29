// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::Arc;

use ndms_instruments::{GRAIN_SCOPE_VALUES, Instrument, parameter_values};
use ndms_media::Audio;

use super::fixtures::{RATE, note_off, note_on, without_allocations};

fn sample() -> Arc<Audio> {
    Arc::new(Audio {
        sample_rate: 32_000,
        frames: (0..8192)
            .map(|i| [(i % 79 - 39) as f32 / 128., (i % 67 - 33) as f32 / 128.])
            .collect(),
    })
}

fn prepare(audio: &Arc<Audio>, params: &[f32]) -> Instrument {
    let state: Vec<_> = params.iter().flat_map(|x| x.to_le_bytes()).collect();
    Instrument::prepare_rack_grain(audio.clone(), 55, Some(&state), RATE).unwrap()
}

#[test]
fn every_control_changes_held_audio_in_its_active_stage() {
    let audio = sample();
    let mut params = parameter_values(10, None).unwrap();
    params[1] = 0.61;
    params[3] = 0.22;
    params[11] = 0.;
    params[15..=18].copy_from_slice(&[0.11, 0.55, 0.3, 0.45]);
    params[22] = 0.67;
    let targets = [
        0.65, 0.15, 0.58, 0.91, 0.12, 0.64, 0.71, 0.78, 0.37, 0.62, 0.78, 1., 0.5, 0.23, 0.85, 0.8,
        0.1, 0.98, 0.2, 0.26, 0.82, 1., 0.13,
    ];
    assert_eq!(targets.len(), params.len());
    for (index, target) in targets.into_iter().enumerate() {
        let mut plain = prepare(&audio, &params);
        let mut edited = prepare(&audio, &params);
        let start = match index {
            15 => 48,
            16 | 17 => 320,
            _ => 1261,
        };
        let mut before = [[0.; 2]; 1261];
        let mut a = [[0.; 2]; 4096];
        let mut b = a;
        without_allocations(|| {
            for device in [&mut plain, &mut edited] {
                device.process(&mut before[..start], &[note_on(58)]);
                if index == 18 {
                    device.process(&mut before[..100], &[note_off(58)]);
                }
            }
            edited.set_automated_parameter(index, target);
            plain.process(&mut a, &[]);
            edited.process(&mut b, &[]);
        });
        assert!(b.iter().flatten().all(|v| v.is_finite()));
        assert!(
            a.iter().zip(b).any(|(x, y)| (x[0] - y[0]).abs() > 1e-4),
            "unchanged parameter {index}"
        );
    }
}

#[test]
fn scan_waits_for_scan_mode_and_sustain_changes_wait_for_the_next_decay() {
    let audio = sample();
    let mut params = parameter_values(10, None).unwrap();
    params[15..=17].copy_from_slice(&[0., 0., 0.5]);
    for mode in [0.5, 1.] {
        params[11] = mode;
        let mut plain = prepare(&audio, &params);
        let mut edited = prepare(&audio, &params);
        let mut a = [[0.; 2]; 2048];
        let mut b = a;
        plain.process(&mut a, &[note_on(58)]);
        edited.process(&mut b, &[note_on(58)]);
        edited.set_automated_parameter(1, 0.75);
        edited.set_automated_parameter(17, 0.1);
        plain.process(&mut a, &[]);
        edited.process(&mut b, &[]);
        assert!(a == b);
        assert!(a.iter().flatten().any(|x| x.abs() > 0.001));
        assert_eq!(plain.sample_playheads(), edited.sample_playheads());
        plain.set_automated_parameter(11, 0.);
        edited.set_automated_parameter(11, 0.);
        plain.process(&mut a, &[]);
        edited.process(&mut b, &[]);
        assert_ne!(plain.sample_playheads(), edited.sample_playheads());
        for device in [&mut plain, &mut edited] {
            device.reset();
            device.set_automated_parameter(11, mode);
        }
        plain.process(&mut a, &[note_on(58)]);
        edited.process(&mut b, &[note_on(58)]);
        assert!(a.iter().zip(b).any(|(x, y)| (x[0] - y[0]).abs() > 0.001));
    }
}

#[test]
fn moving_and_resizing_a_cloud_keeps_existing_grains_and_the_dry_cursor() {
    let audio = sample();
    let mut params = parameter_values(10, None).unwrap();
    params[2] = 0.;
    params[8] = 0.;
    params[22] = 0.5;
    let mut steady = prepare(&audio, &params);
    let mut edited = prepare(&audio, &params);
    let mut block = [[0.; 2]; 640];
    for device in [&mut steady, &mut edited] {
        device.process(&mut block, &[note_on(55)]);
    }
    let mut a = [0.; GRAIN_SCOPE_VALUES];
    let mut b = a;
    assert!(edited.grain_scope(&mut a) > 2);
    edited.set_automated_parameter(0, 0.4);
    edited.set_automated_parameter(3, 0.9);
    edited.set_automated_parameter(11, 1.);
    let mut expected = block;
    steady.process(&mut expected[..64], &[]);
    edited.process(&mut block[..64], &[]);
    assert_eq!(block[..64], expected[..64]);
    assert_eq!(steady.grain_scope(&mut a), edited.grain_scope(&mut b));
    assert_eq!(a, b);
    let pos = edited.sample_playheads().unwrap()[0];
    assert!((pos - (0.4 - 5. / 36.)).abs() < 1e-6);
    edited.set_automated_parameter(11, 0.);
    edited.set_automated_parameter(1, 0.);
    edited.process(&mut block, &[]);
    assert!(edited.sample_playheads().unwrap()[0] < 0.3);
    edited.set_automated_parameter(11, 0.5);
    edited.process(&mut block[..1], &[]);
    assert_eq!(edited.sample_playheads().unwrap()[0], 0.4);
}

#[test]
fn seek_clears_the_cloud_and_reset_repeats_the_edited_patch() {
    let audio = sample();
    let mut params = parameter_values(10, None).unwrap();
    let mut edited = prepare(&audio, &params);
    let mut frames = [[0.; 2]; 4096];
    edited.process(&mut frames, &[note_on(58)]);
    let mut scope = [0.; GRAIN_SCOPE_VALUES];
    for (i, value) in [(1, 0.8), (11, 0.), (13, 0.15), (14, 0.97), (22, 0.3)] {
        params[i] = value;
        edited.set_automated_parameter(i, value);
    }
    let mut fresh = prepare(&audio, &params);
    let mut expected = frames;
    fresh.process(&mut expected, &[note_on(58)]);
    without_allocations(|| {
        edited.process(&mut frames[..17], &[]);
        edited.release_for_playback_seek();
        assert_eq!(edited.grain_scope(&mut scope), 2);
        assert_eq!(scope[..2], [0.; 2]);
        edited.process(&mut frames, &[]);
        assert!(frames.iter().all(|&x| x == [0.; 2]));
        edited.reset();
        edited.set_automated_parameter(13, f32::NAN);
        edited.set_automated_parameter(usize::MAX, 0.);
        edited.process(&mut frames, &[note_on(58)]);
    });
    assert!(frames == expected);
}

#[test]
fn cutoff_and_resonance_follow_the_native_five_millisecond_sweep() {
    let mut params = parameter_values(10, None).unwrap();
    params[22] = 0.;
    let mut device = prepare(&sample(), &params);
    device.process(&mut [[0.; 2]; 1024], &[note_on(58)]);
    device.set_automated_parameter(13, 0.15);
    device.set_automated_parameter(14, 0.9);
    let mut frames = [[0.; 2]; 512];
    for block in frames.chunks_mut(37) {
        device.process(block, &[]);
    }
    // GrainSynth.cpp at ea4778c2, 32 kHz stereo saws at root 55, rendered at 48 kHz.
    for (index, expected) in [
        (0, [-0.03365458, 0.06927957]),
        (47, [0.09849661, -0.03638263]),
        (239, [0.07725062, 0.02755832]),
        (511, [-0.00196158, 0.07311167]),
    ] {
        for (sample, value) in frames[index].iter().zip(expected) {
            assert!((sample - value).abs() < 3e-6, "frame {index}");
        }
    }
}

#[test]
fn owned_sample_survives_a_graph_edit_and_restores_its_saved_controls() {
    let audio = sample();
    let mut params = parameter_values(10, None).unwrap();
    params[19] = 0.72;
    params[22] = 0.4;
    let mut playing = prepare(&audio, &params);
    let mut next = prepare(&audio, &params);
    let mut reference = prepare(&audio, &params);
    let mut expected = [[0.; 2]; 4096];
    let mut frames = expected;
    reference.process(&mut expected, &[note_on(60)]);
    without_allocations(|| {
        playing.set_automated_parameter(19, 0.);
        playing.process(&mut frames[..1024], &[note_on(60)]);
        next.continue_midi_routing_from(&mut playing);
        next.process(&mut frames[1024..], &[]);
    });
    assert!(frames[..1024].iter().all(|&x| x == [0.; 2]));
    assert!(frames[1024..] == expected[1024..]);
    assert!(frames[1024..].iter().flatten().any(|x| x.abs() > 0.001));
}
