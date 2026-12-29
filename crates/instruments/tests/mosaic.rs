// SPDX-License-Identifier: AGPL-3.0-only

mod mosaic {
    pub mod fixtures;
    mod loading;
    mod sf2_import;
    mod sfz;
}

use std::fs;

use ndms_instruments::{Instrument, InstrumentError, REGISTRATIONS, read_mosaic_program};
use ndms_midi::MidiEventKind;
use serde_json::json;

use mosaic::fixtures::{
    RATE, compare, event, note_off, note_on, open, sample, track, without_allocations,
};

const LEGACY: &[u8] = include_bytes!("mosaic/legacy-state.bin");
const SOUNDFONT: &[u8] = include_bytes!("mosaic/oracle.sf2");
const SF2_PROGRAM: &str = "mosaic 1\nfile oracle.sf2 sf2=0 pre=2 post=3\nzone f=0 root=60 klo=60 khi=60 s=2 e=1024 lm=2 ls=200 le=700\n";

fn state(parameters: &[f32], text: &str) -> Vec<u8> {
    let mut bytes = b"MOSC".to_vec();
    bytes.extend(1_u32.to_le_bytes());
    bytes.extend((parameters.len() as u32).to_le_bytes());
    for parameter in parameters {
        bytes.extend(parameter.to_le_bytes());
    }
    bytes.extend((text.len() as u32).to_le_bytes());
    bytes.extend(text.as_bytes());
    bytes
}

#[test]
fn legacy_loop_release_and_soundfont_match_native() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let registration = REGISTRATIONS
        .iter()
        .find(|registration| registration.kind == 17)
        .unwrap();
    assert_eq!(registration.slug, "mosaic");
    assert_eq!(registration.parameters.len(), 34);
    assert_eq!(registration.parameters[33].id, "envexp");
    let instrument = json!({"kind":17,"state":"plugin-states/device.bin"});
    let doc = open(root, &instrument, LEGACY);
    sample(&root.join("oracle.wav"));
    let mut device = Instrument::prepare(&doc, &track(instrument.clone()), RATE).unwrap();
    compare(
        &mut device,
        60,
        include_bytes!("mosaic/mosaic-checkpoints.f32le"),
    );

    fs::write(root.join("oracle.sf2"), SOUNDFONT).unwrap();
    let doc = open(root, &instrument, &state(&[], SF2_PROGRAM));
    let mut device = Instrument::prepare(&doc, &track(instrument), RATE).unwrap();
    let mut block = [[1.0; 2]; 256];
    device.process(&mut block, &[note_on(59), note_on(61)]);
    assert_eq!(block, [[0.0; 2]; 256]);
    device.reset();
    compare(
        &mut device,
        60,
        include_bytes!("mosaic/mosaic-sf2-checkpoints.f32le"),
    );
}

#[test]
fn mosaic_layers_advance_round_robin_and_honor_pedal_and_reset() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let instrument = json!({"kind":17,"state":"plugin-states/device.bin"});
    let program = "mosaic 1\nfile samples:fixture%20mono.wav\ngroup seq=2\n\
        zone f=0 seq=1 vlo=80 lm=1 pan=-1\nzone f=0 seq=2 vlo=80 lm=1 pan=1\n";
    let mut params = REGISTRATIONS
        .iter()
        .find(|registration| registration.kind == 17)
        .unwrap()
        .parameters
        .iter()
        .map(|parameter| parameter.default)
        .collect::<Vec<_>>();
    params[7] = -1.0;
    let doc = open(root, &instrument, &state(&params, program));
    sample(&root.join("fixture mono.wav"));
    let mut device = Instrument::prepare(&doc, &track(instrument), RATE).unwrap();
    let mut first = [[0.0; 2]; 128];
    let mut held = first;
    let mut released = first;
    let mut second = first;
    let mut replay = first;
    without_allocations(|| {
        device.process(
            &mut first,
            &[
                event(MidiEventKind::ControlChange {
                    controller: 64,
                    value: 127,
                }),
                note_on(60),
            ],
        );
        device.process(&mut held, &[note_off(60)]);
        device.process(
            &mut released,
            &[event(MidiEventKind::ControlChange {
                controller: 64,
                value: 0,
            })],
        );
        device.process(&mut second, &[note_on(61)]);
        device.reset();
        device.process(&mut replay, &[note_on(60)]);
    });
    assert_eq!(first, replay);
    assert!(first.iter().any(|frame| frame[0].abs() > 0.01));
    assert!(held.iter().any(|frame| frame[0].abs() > 0.01));
    assert!(first.iter().all(|frame| frame[1] == 0.0));
    assert!(
        released[100..]
            .iter()
            .flatten()
            .all(|&sample| sample == 0.0)
    );
    assert!(second.iter().any(|frame| frame[1].abs() > 0.01));
    assert!(second.iter().all(|frame| frame[0].abs() < 1e-7));
    let notes = (0..=127).map(note_on).collect::<Vec<_>>();
    without_allocations(|| {
        device.process(&mut first, &notes);
        assert!(first.iter().flatten().all(|sample| sample.is_finite()));
        device.process(&mut first, &[event(MidiEventKind::AllNotesOff)]);
    });
    assert!(first.iter().flatten().all(|&sample| sample == 0.0));
}

#[test]
fn mosaic_scope_reports_original_zone_ids_and_pedal_while_a_file_is_missing() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    sample(&root.join("fixture.wav"));
    let absent = root.join("absent.wav");
    let program = format!(
        "mosaic 1\nfile {}\nfile fixture.wav\nzone f=0\nzone f=1 lm=1\nzone f=1 trig=1\n",
        absent.display().to_string().replace(' ', "%20")
    );
    let instrument = json!({"kind":17,"state":"plugin-states/device.bin"});
    let doc = open(root, &instrument, &state(&[], &program));
    let assets = read_mosaic_program(&doc, &program).unwrap();
    assert_eq!(assets.file_count(), 2);
    assert_eq!(assets.zone_count(), 3);
    assert_eq!(assets.missing, 1);
    assert!(assets.zone(0).is_none());
    assert!(assets.zone(1).is_some());

    let mut device = Instrument::prepare(&doc, &track(instrument), RATE).unwrap();
    let scope = device.observe_synth_scope().unwrap();
    let mut values = [f32::NAN; 138];
    let mut audio = [[0.0; 2]; 128];
    assert_eq!(scope.read(&mut values), 138);
    assert_eq!(values[1], 64.0);
    assert_eq!(values[15], 0.0);
    without_allocations(|| {
        device.process(&mut audio, &[note_on(60)]);
        assert_eq!(scope.read(&mut values), 138);
        assert_eq!([values[0], values[15], values[16]], [1.0, 1.0, 4.0]);
        assert!(values[6] > 0.0);
        scope.read(&mut values);
        assert_eq!(values[6], 0.0);

        device.process(
            &mut audio,
            &[event(MidiEventKind::ControlChange {
                controller: 64,
                value: 127,
            })],
        );
        device.process(&mut audio, &[note_off(60)]);
        scope.read(&mut values);
        assert_eq!([values[3], values[5], values[16]], [1.0, 1.0, 5.0]);

        device.process(
            &mut audio,
            &[event(MidiEventKind::ControlChange {
                controller: 64,
                value: 0,
            })],
        );
        scope.read(&mut values);
        assert_eq!([values[4], values[5], values[15]], [1.0, 0.0, 2.0]);
        assert!(values[16..18].contains(&10.0));

        device.reset();
        scope.read(&mut values);
        assert_eq!([values[0], values[15]], [0.0, 0.0]);
    });
}

#[test]
fn mosaic_rejects_malformed_or_unavailable_state() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let instrument = json!({"kind":17,"state":"plugin-states/device.bin"});
    for invalid in [
        LEGACY[..LEGACY.len() - 1].to_vec(),
        state(&[f32::NAN], ""),
        state(&[], "mosaic 2\n"),
        state(&[], "mosaic 1\nzone f=5\n"),
    ] {
        let doc = open(root, &instrument, &invalid);
        assert!(matches!(
            Instrument::prepare(&doc, &track(instrument.clone()), RATE),
            Err(InstrumentError::Invalid(_) | InstrumentError::Unsupported(_))
        ));
    }
    for program in [
        "mosaic 1\nfile samples:../hidden.wav\nzone f=0\n",
        "mosaic 1\nfile absent.wav\nzone f=0\n",
    ] {
        let doc = open(root, &instrument, &state(&[], program));
        assert!(matches!(
            Instrument::prepare(&doc, &track(instrument.clone()), RATE),
            Err(InstrumentError::Asset(_))
        ));
    }
    fs::write(root.join("oracle.sf2"), &SOUNDFONT[..120]).unwrap();
    let doc = open(root, &instrument, &state(&[], SF2_PROGRAM));
    assert!(matches!(
        Instrument::prepare(&doc, &track(instrument), RATE),
        Err(InstrumentError::Invalid(_))
    ));
}

#[test]
fn routing_handoff_keeps_mosaic_sound_and_replacement_readback() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    sample(&root.join("fixture.wav"));
    let instrument = json!({"kind":17,"state":"plugin-states/device.bin"});
    let program = "mosaic 1\nfile fixture.wav\nzone f=0 lm=1\n";
    let doc = open(root, &instrument, &state(&[], program));
    let track = track(instrument);
    let prepare = || Instrument::prepare(&doc, &track, RATE).unwrap();
    let mut old = prepare();
    let mut next = prepare();
    let mut reference = prepare();
    let old_scope = old.observe_synth_scope().unwrap();
    let next_scope = next.observe_synth_scope().unwrap();
    let old_assets = old.mosaic_readback().unwrap().clone();
    let next_assets = next.mosaic_readback().unwrap().clone();
    let next_zone = next_assets.zone(0).unwrap();
    assert!(!std::ptr::eq(old_assets.zone(0).unwrap(), next_zone));

    let mut audio = [[0.0; 2]; 128];
    let mut expected = audio;
    old.process(&mut audio, &[note_on(60)]);
    reference.process(&mut expected, &[note_on(60)]);
    assert_eq!(audio, expected);

    let mut old_values = [0.0; 138];
    let mut next_values = [0.0; 138];
    assert_eq!(old_scope.read(&mut old_values), 138);
    old_scope.read(&mut old_values);
    assert_eq!(old_values[2], 1.0);
    assert_eq!(next_scope.read(&mut next_values), 138);
    assert_eq!(next_values[2], 0.0);

    without_allocations(|| {
        assert!(old.can_continue_midi_routing() && next.can_continue_midi_routing());
        next.continue_midi_routing_from(&mut old);
        next.process(&mut audio, &[]);
    });

    reference.process(&mut expected, &[]);
    assert!(expected.iter().flatten().any(|sample| sample.abs() > 0.01));
    assert_eq!(audio, expected);
    let mut old_after = [0.0; 138];
    old_scope.read(&mut old_after);
    assert_eq!(old_after, old_values);
    next_scope.read(&mut next_values);
    assert_eq!(next_values[2], 1.0);
    assert!(next_values[7] > old_values[7]);
    assert!(std::ptr::eq(
        next.mosaic_readback().unwrap().zone(0).unwrap(),
        next_zone
    ));
}

#[test]
fn mosaic_continuous_controls_keep_the_zone_playing_and_match_saved_settings() {
    use ndms_instruments::named_automation_parameter;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    sample(&root.join("fixture.wav"));
    let instrument = json!({"kind":17,"state":"plugin-states/device.bin"});
    let program = "mosaic 1\nfile fixture.wav\nzone f=0 lm=1 pan=0.2\n";
    let row = REGISTRATIONS.iter().find(|r| r.kind == 17).unwrap();
    let mut values: Vec<_> = row.parameters.iter().map(|p| p.default).collect();
    values[8] = 1. / 3.;
    let prepare = |values: &[f32]| {
        let doc = open(root, &instrument, &state(values, program));
        Instrument::prepare(&doc, &track(instrument.clone()), RATE).unwrap()
    };
    assert_eq!(named_automation_parameter(17, 9), Some("cutoff"));
    assert_eq!(named_automation_parameter(17, 19), None);
    let mut count = 0;
    for (index, param) in row.parameters.iter().enumerate() {
        if named_automation_parameter(17, index).is_none() {
            continue;
        }
        let value = if param.default < 0.5 { 0.73 } else { 0.23 };
        let mut changed = values.clone();
        changed[index] = value;
        let mut actual = prepare(&values);
        let mut expected = prepare(&changed);
        let mut a = [[0.; 2]; 1024];
        let mut b = a;
        without_allocations(|| {
            actual.set_automated_parameter(index, value);
            actual.process(&mut a, &[note_on(60)]);
            expected.process(&mut b, &[note_on(60)]);
        });
        let error = a
            .iter()
            .flatten()
            .zip(b.iter().flatten())
            .map(|(a, b)| (a - b).abs())
            .fold(0_f32, f32::max);
        assert!(error < 2e-6, "{}: {error}", param.id);
        count += 1;
    }
    let mut playing = prepare(&values);
    let mut a = [[0.; 2]; 512];
    without_allocations(|| {
        playing.process(&mut a, &[note_on(60)]);
        assert!(a.iter().flatten().any(|x| x.abs() > 0.0001));
        playing.set_automated_parameter(0, 0.);
        playing.process(&mut a, &[]);
        assert!(a.iter().flatten().all(|x| *x == 0.));
        playing.set_automated_parameter(0, 1.);
        playing.process(&mut a, &[]);
        assert!(a.iter().flatten().any(|x| x.abs() > 0.0001));
    });
    eprintln!("mosaic: {count} controls");
}
