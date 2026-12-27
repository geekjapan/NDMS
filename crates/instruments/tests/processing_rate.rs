// SPDX-License-Identifier: AGPL-3.0-only

use ndms_instruments::{Instrument, InstrumentError, REGISTRATIONS};
use ndms_media::Audio;
use ndms_midi::{MidiEvent, MidiEventKind};
use ndms_project::ProjectDocument;
use serde_json::json;

fn note_on() -> MidiEvent {
    MidiEvent {
        frame_offset: 0,
        track: 0,
        role: 0,
        channel: 0,
        kind: MidiEventKind::NoteOn {
            note_id: 1,
            pitch: 60,
            velocity: ndms_midi::normalized_velocity(127),
        },
    }
}

#[test]
fn embedded_sampler_steps_in_source_frames_at_fractional_output_rates() {
    for (rate, source_rate, output_len) in [(48_000.5, 48_000, 4096), (0.5, 2, 3)] {
        let frames = 16_384;
        let audio = Audio {
            sample_rate: source_rate,
            frames: (0..frames)
                .map(|frame| [0.25 + frame as f32 / frames as f32, -0.125])
                .collect(),
        };
        let mut sampler = Instrument::prepare_embedded_sampler(audio, 60, false, None, rate)
            .expect("embedded sampler");
        let mut output = vec![[f32::NAN; 2]; output_len];
        sampler.process(&mut output, &[note_on()]);
        assert!(output.iter().flatten().all(|sample| sample.is_finite()));
        assert!(
            output
                .iter()
                .any(|[left, right]| *left > 0.0 && *right < 0.0)
        );
        let step = f64::from(source_rate) / rate;
        for (index, &[left, right]) in output.iter().enumerate() {
            let source_left = (0.25 + index as f64 * step / frames as f64) as f32;
            assert!((left - right * (source_left / -0.125)).abs() < 2e-7);
        }
        let expected = (output_len as f64 * step / frames as f64) as f32;
        let actual = sampler.sample_playheads().unwrap()[0];
        assert!(
            (actual - expected).abs() <= expected * 2e-7,
            "{rate} Hz: cursor {actual} should be {expected}"
        );
    }
}

#[test]
fn synth_renders_different_samples_when_output_clock_changes() {
    let document = ProjectDocument::new();
    let track = json!({"instrument":{"kind":0}});
    let mut integral = Instrument::prepare(&document, &track, 48_000_u32).unwrap();
    let mut whole = Instrument::prepare(&document, &track, 48_000.0).unwrap();
    let mut fractional = Instrument::prepare(&document, &track, 48_000.5).unwrap();
    let mut expected = [[0.0; 2]; 512];
    let mut from_whole = [[0.0; 2]; 512];
    let mut from_fractional = [[0.0; 2]; 512];

    integral.process(&mut expected, &[note_on()]);
    whole.process(&mut from_whole, &[note_on()]);
    fractional.process(&mut from_fractional, &[note_on()]);

    assert_eq!(from_whole, expected);
    assert!(expected.iter().flatten().any(|sample| sample.abs() > 1e-4));
    assert!(
        from_fractional
            .iter()
            .flatten()
            .all(|sample| sample.is_finite())
    );
    assert_ne!(from_fractional, expected);
}

#[test]
fn instrument_families_render_finite_blocks_at_fractional_rates() {
    let document = ProjectDocument::new();
    for registration in REGISTRATIONS {
        let manifest = json!({"kind": registration.kind, "slug": registration.slug});
        for rate in [0.5, 48_000.5] {
            let mut instrument = Instrument::prepare_with_state(&document, &manifest, None, rate)
                .unwrap_or_else(|error| panic!("{} at {rate} Hz: {error}", registration.slug));
            let mut output = [[f32::NAN; 2]; 128];
            instrument.set_transport(0.0, rate * 0.5, true);
            instrument.process(&mut output, &[note_on()]);
            assert!(
                output.iter().flatten().all(|sample| sample.is_finite()),
                "{} at {rate} Hz",
                registration.slug
            );
        }
    }
}

#[test]
fn invalid_processing_rates_fail_at_prepare_boundaries() {
    let document = ProjectDocument::new();
    let manifest = json!({"kind":0});
    let audio = Audio {
        sample_rate: 48_000,
        frames: vec![[0.0; 2]; 8],
    };
    for rate in [
        0.0,
        -1.0,
        f64::NAN,
        f64::INFINITY,
        f64::EPSILON.powi(3),
        4_294_967_296.0,
    ] {
        assert!(matches!(
            Instrument::prepare_with_state(&document, &manifest, None, rate),
            Err(InstrumentError::Invalid(_))
        ));
        assert!(matches!(
            Instrument::prepare_embedded_sampler(audio.clone(), 60, false, None, rate),
            Err(InstrumentError::Invalid(_))
        ));
        assert!(matches!(
            Instrument::prepare_rack_grain(audio.clone().into(), 60, None, rate),
            Err(InstrumentError::Invalid(_))
        ));
    }
}

#[test]
fn stretch_provider_rejects_unrepresentable_source_steps_before_render() {
    let mut state = [0; 24];
    state[..4].copy_from_slice(b"SLC1");
    state[4] = 4; // Legacy stretch playback flag.
    let mut audio = Audio {
        sample_rate: 500,
        frames: vec![[0.25, -0.125]; 2048],
    };
    Instrument::prepare_embedded_sampler(audio.clone(), 60, false, Some(&state), 0.5)
        .expect("stretch supports a source step of 1000");
    audio.sample_rate = 501;
    assert!(matches!(
        Instrument::prepare_embedded_sampler(audio, 60, false, Some(&state), 0.5),
        Err(InstrumentError::Unsupported("sampler stretch source step"))
    ));
}

#[test]
fn rate_scaled_delay_buffers_fail_before_oversized_preparation() {
    let document = ProjectDocument::new();
    for kind in [5, 11] {
        let manifest = json!({"kind": kind});
        assert!(matches!(
            Instrument::prepare_with_state(&document, &manifest, None, 384_000.5),
            Err(InstrumentError::Unsupported(_))
        ));
    }
}

#[test]
fn fractional_factory_grain_renders_with_its_nominal_pcm_source() {
    let document = ProjectDocument::new();
    let manifest = json!({"kind": 10});
    let rate = 48_000.5;
    let audio = Instrument::default_grain_sample(48_000).unwrap();
    let mut factory = Instrument::prepare_with_state(&document, &manifest, None, rate).unwrap();
    let mut bound = Instrument::prepare_rack_grain(audio.into(), 60, None, rate).unwrap();
    let mut whole = Instrument::prepare_with_state(&document, &manifest, None, 48_000).unwrap();
    let mut expected = [[0.0; 2]; 2048];
    let mut actual = [[0.0; 2]; 2048];
    factory.process(&mut expected, &[note_on()]);
    bound.process(&mut actual, &[note_on()]);
    assert!(expected.iter().flatten().any(|sample| sample.abs() > 1e-4));
    assert_eq!(actual, expected);
    whole.process(&mut actual, &[note_on()]);
    assert_ne!(actual, expected);
}
