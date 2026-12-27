// SPDX-License-Identifier: AGPL-3.0-only

use ndms_effects::{PrepareSpec, ProcessContext, Processor};
use ndms_instruments::Instrument;
use ndms_media::Audio;
use ndms_midi::{MidiEvent, MidiEventKind};
use ndms_midi_effects::MidiEffectKind;
use ndms_project::ProjectDocument;
use ndms_racks::{
    AudioRack, Chain, Child, EmbeddedSample, InstrumentRack, MidiRack, Payload, RackError,
    RackKind, RackState,
};
use ndms_transport::TempoMap;

fn context() -> ProcessContext<'static> {
    ProcessContext {
        start_frame: 0,
        beat: 0.0,
        bpm: 120.0,
        playing: true,
        beats_per_bar: 4.0,
        sidechain: None,
    }
}

fn note_on() -> MidiEvent {
    MidiEvent {
        frame_offset: 0,
        track: 0,
        role: 0,
        channel: 0,
        kind: MidiEventKind::NoteOn {
            note_id: 1,
            pitch: 60,
            velocity: 1.0,
        },
    }
}

#[test]
fn midi_rack_releases_a_four_beat_note_at_the_fractional_rate() {
    let tempo = TempoMap::constant(120.0).unwrap();
    let mut state = RackState::empty(RackKind::Midi);
    let length = MidiEffectKind::NoteLength;
    let mut params = (0..length.param_count())
        .map(|index| length.param(index).unwrap().default)
        .collect::<Vec<_>>();
    let division = (0..length.param_count())
        .find(|&index| length.param(index).unwrap().name == "Division")
        .unwrap();
    params[division] = 5.0;
    state.chains.push(Chain {
        midi: vec![Child {
            kind: length as i32,
            params,
            ..Child::default()
        }],
        ..Chain::default()
    });

    for (rate, end) in [(48_000.5, 96_001), (0.5, 1)] {
        let mut rack = MidiRack::prepare(&state, rate, &tempo).unwrap();
        let mut events = Vec::new();
        rack.process(0, end, &[note_on()], |event| events.push(event));
        assert_eq!(events.as_slice(), &[note_on()]);
        events.clear();
        rack.process(u64::from(end), 2, &[], |event| events.push(event));
        assert!(
            matches!(
                events.as_slice(),
                [MidiEvent {
                    frame_offset: 0,
                    kind: MidiEventKind::NoteOff { pitch: 60, .. },
                    ..
                }]
            ),
            "rate {rate}, events {events:?}"
        );
    }
}

#[test]
fn audio_rack_outputs_the_fractional_echo_on_both_adjacent_frames() {
    let mut state = RackState::empty(RackKind::Audio);
    state.chains.push(Chain {
        effects: vec![Child {
            kind: 3,
            params: vec![
                0.0, 0.5, 0.5, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.5, 0.0, 0.0,
                0.0, 1.0, 0.0, 0.0, 0.5, 0.0, 1.0, 0.0,
            ],
            ..Child::default()
        }],
        ..Chain::default()
    });

    let mut rack = AudioRack::prepare(
        &state,
        PrepareSpec {
            sample_rate: 48_000.5,
            max_block: 128,
        },
    )
    .unwrap();
    let mut audio = vec![[0.0; 2]; 48_300];
    audio[0] = [0.5, -0.25];
    rack.process(&mut audio, context());
    let nonzero = audio
        .iter()
        .copied()
        .enumerate()
        .filter(|&(_, frame)| frame != [0.0; 2])
        .collect::<Vec<_>>();
    assert_eq!(
        nonzero,
        [
            (48_260, [0.25, 0.0]),
            (48_261, [0.25, 0.0]),
            (48_294, [0.0, -0.125]),
            (48_295, [0.0, -0.125]),
        ]
    );

    let mut rack = AudioRack::prepare(
        &state,
        PrepareSpec {
            sample_rate: 0.5,
            max_block: 2,
        },
    )
    .unwrap();
    let mut audio = [[0.5, -0.25], [0.0; 2], [0.0; 2], [0.0; 2], [0.0; 2]];
    rack.process(&mut audio, context());
    assert_eq!(
        audio,
        [[0.0; 2], [0.0; 2], [0.0; 2], [0.5, -0.25], [0.0; 2]]
    );
}

#[test]
fn instrument_rack_passes_the_exact_clock_to_a_nested_drum_sampler() {
    let doc = ProjectDocument::new();
    let tempo = TempoMap::constant(120.0).unwrap();
    for (rate, file_rate) in [(48_000.5_f64, 48_000), (0.5, 2)] {
        let frames = (0..256)
            .map(|index| {
                let left = (index % 7) as f32 * 0.125 - 0.25;
                let right = if index % 5 == 0 { -0.5 } else { 0.25 };
                [left, right]
            })
            .collect::<Vec<_>>();
        let mut drum = RackState::empty(RackKind::Drum);
        drum.chains.push(Chain {
            trigger: 60,
            instrument: Child {
                kind: 1,
                ..Child::default()
            },
            sampler: Some(EmbeddedSample {
                root: 60,
                loop_enabled: false,
                channels: 2,
                frames: frames.len() as i64,
                sample_rate: f64::from(file_rate),
                samples: frames.iter().copied().flatten().collect(),
            }),
            ..Chain::default()
        });
        let mut state = RackState::empty(RackKind::Instrument);
        state.chains.push(Chain {
            instrument: Child {
                kind: 4,
                payload: Payload::Rack(Box::new(drum)),
                ..Child::default()
            },
            ..Chain::default()
        });

        let source = Audio {
            sample_rate: file_rate,
            frames,
        };
        let mut leaf =
            Instrument::prepare_embedded_sampler(source.clone(), 60, false, None, rate).unwrap();
        let mut rounded =
            Instrument::prepare_embedded_sampler(source, 60, false, None, rate.round()).unwrap();
        let mut rack = InstrumentRack::prepare(&doc, &state, rate, 64, &tempo).unwrap();
        let notes = [note_on()];
        let mut expected = [[0.0; 2]; 64];
        let mut rounded_audio = [[0.0; 2]; 64];
        let mut actual = [[0.0; 2]; 64];
        leaf.set_transport(0.0, rate / 2.0, true);
        leaf.process(&mut expected, &notes);
        rounded.set_transport(0.0, rate.round() / 2.0, true);
        rounded.process(&mut rounded_audio, &notes);
        rack.process(&mut actual, &notes, context());
        assert!(expected.iter().any(|frame| frame[0] != frame[1]));
        assert!(expected != rounded_audio, "rate {rate}");
        assert!(actual == expected, "rate {rate}");
    }
}

#[test]
fn rack_prepare_rejects_invalid_processing_rates_even_without_children() {
    let tempo = TempoMap::constant(120.0).unwrap();
    let doc = ProjectDocument::new();
    for rate in [0.0, -1.0, f64::NAN, f64::INFINITY, 4_294_967_296.0] {
        assert!(matches!(
            AudioRack::prepare(
                &RackState::empty(RackKind::Audio),
                PrepareSpec {
                    sample_rate: rate,
                    max_block: 128
                },
            ),
            Err(RackError::Invalid(_))
        ));
        assert!(matches!(
            InstrumentRack::prepare(
                &doc,
                &RackState::empty(RackKind::Instrument),
                rate,
                128,
                &tempo
            ),
            Err(RackError::Invalid(_))
        ));
        assert!(matches!(
            MidiRack::prepare(&RackState::empty(RackKind::Midi), rate, &tempo),
            Err(RackError::Invalid(_))
        ));
    }
}
