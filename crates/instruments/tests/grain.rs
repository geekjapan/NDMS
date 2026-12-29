// SPDX-License-Identifier: AGPL-3.0-only

#[path = "grain/automation.rs"]
mod automation;

#[path = "mosaic/fixtures.rs"]
mod fixtures;

use std::fs;

use ndms_instruments::{Instrument, InstrumentError, REGISTRATIONS};
use ndms_midi::MidiEventKind;
use serde_json::json;

use fixtures::{RATE, compare, event, note_off, note_on, open, sample, track, without_allocations};

const LEGACY: &[u8] = include_bytes!("grain/legacy-params.bin");

#[test]
fn legacy_full_wet_and_custom_sample_match_native() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let registration = REGISTRATIONS
        .iter()
        .find(|registration| registration.kind == 10)
        .unwrap();
    assert_eq!(registration.slug, "grain");
    assert_eq!(registration.parameters.len(), 23);
    assert_eq!(registration.parameters[22].id, "drywet");
    let legacy = json!({"kind":10, "state":"plugin-states/device.bin"});
    let doc = open(root, &legacy, LEGACY);
    let mut device = Instrument::prepare(&doc, &track(legacy), RATE).unwrap();
    compare(
        &mut device,
        60,
        include_bytes!("grain/grain-checkpoints.f32le"),
    );
    device.reset();
    compare(
        &mut device,
        60,
        include_bytes!("grain/grain-checkpoints.f32le"),
    );

    sample(&root.join("custom.wav"));
    let mut parameters: Vec<_> = LEGACY
        .chunks_exact(4)
        .map(|bytes| f32::from_le_bytes(bytes.try_into().unwrap()))
        .collect();
    parameters[1] = 0.8;
    parameters[2] = 0.0;
    parameters[3] = 0.0;
    parameters[11] = 0.0;
    parameters[21] = 2.0 / 3.0;
    parameters.push(0.45);
    let custom =
        json!({"kind":10, "sampler":{"sample":"custom.wav","rootNote":50,"params":parameters}});
    let doc = open(root, &custom, &[]);
    let mut device = Instrument::prepare(&doc, &track(custom), RATE).unwrap();
    compare(
        &mut device,
        55,
        include_bytes!("grain/grain-dry-checkpoints.f32le"),
    );
}

#[test]
fn grain_voices_release_stop_and_handle_parameter_limits() {
    let temp = tempfile::tempdir().unwrap();
    let mut parameters = [1.0; 23];
    parameters[1] = -4.0;
    parameters[3] = 4.0;
    parameters[18] = -1.0;
    let instrument = json!({"kind":10, "sampler":{"params":parameters}});
    let doc = open(temp.path(), &instrument, &[]);
    let mut device = Instrument::prepare(&doc, &track(instrument), 44_100).unwrap();
    let mut block = [[0.0; 2]; 256];
    let notes = (48..80).map(note_on).collect::<Vec<_>>();
    let releases = (48..80).map(note_off).collect::<Vec<_>>();
    without_allocations(|| {
        device.process(&mut block, &notes);
        device.process(&mut block, &releases);
        device.process(&mut block, &[]);
        assert!(block.iter().flatten().all(|sample| sample.is_finite()));
        device.process(
            &mut block,
            &[note_on(60), event(MidiEventKind::AllNotesOff)],
        );
    });
    assert!(block.iter().flatten().all(|sample| *sample == 0.0));
}

#[test]
fn missing_grain_asset_errors_until_relinked_inside_an_approved_root() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let reference = json!({"kind":10,"sampler":{"sample":"custom.wav"}});
    let doc = open(root, &reference, &[]);
    sample(&root.join("custom.wav"));
    assert!(Instrument::prepare(&doc, &track(reference.clone()), RATE).is_ok());
    let moved = tempfile::tempdir().unwrap();
    fs::rename(root.join("custom.wav"), moved.path().join("custom.wav")).unwrap();
    assert!(matches!(
        Instrument::prepare(&doc, &track(reference.clone()), RATE),
        Err(InstrumentError::Asset(_))
    ));
    let doc = doc.with_asset_roots(&[moved.path().to_path_buf()]).unwrap();
    assert!(Instrument::prepare(&doc, &track(reference), RATE).is_ok());
    let invalid = json!({"kind":10,"sampler":{"sample":"../custom.wav"}});
    assert!(matches!(
        Instrument::prepare(&doc, &track(invalid), RATE),
        Err(InstrumentError::Asset(_))
    ));
}

#[test]
fn grain_defers_note_off_while_the_sustain_pedal_is_down() {
    let temp = tempfile::tempdir().unwrap();
    let mut params: Vec<_> = REGISTRATIONS
        .iter()
        .find(|registration| registration.kind == 10)
        .unwrap()
        .parameters
        .iter()
        .map(|parameter| parameter.default)
        .collect();
    params[18] = 0.0;
    params[22] = 0.0;
    let instrument = json!({"kind":10,"sampler":{"params":params}});
    let doc = open(temp.path(), &instrument, &[]);
    let mut device = Instrument::prepare(&doc, &track(instrument), RATE).unwrap();
    let pedal = |value| {
        event(MidiEventKind::ControlChange {
            controller: 64,
            value,
        })
    };
    let mut block = [[0.0; 2]; 512];
    without_allocations(|| {
        device.process(&mut block, &[note_on(60)]);
        device.process(&mut block, &[pedal(127), note_off(60)]);
        assert!(
            block[200..]
                .iter()
                .flatten()
                .any(|sample| sample.abs() > 1e-3)
        );
        device.process(&mut block, &[pedal(0)]);
    });
    assert!(block[200..].iter().flatten().all(|&sample| sample == 0.0));
}

#[test]
fn owned_rack_sample_renders_identically_to_the_same_approved_source() {
    use std::sync::Arc;

    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("custom.wav");
    sample(&path);
    let audio = Arc::new(ndms_media::Audio::read(&path).unwrap());
    let row = json!({
        "kind":10, "state":"plugin-states/device.bin",
        "sampler":{"sample":"custom.wav","rootNote":50}
    });
    let doc = open(temp.path(), &row, LEGACY);
    let mut external = Instrument::prepare(&doc, &track(row), RATE).unwrap();
    let mut bound = Instrument::prepare_rack_grain(audio, 50, Some(LEGACY), RATE).unwrap();
    fs::remove_file(path).unwrap();
    let mut from_file = [[0.0_f32; 2]; 4096];
    let mut from_binding = [[0.0_f32; 2]; 4096];
    let events = [note_on(55)];
    external.process(&mut from_file, &events);
    bound.process(&mut from_binding, &events);
    assert_eq!(from_file, from_binding);
    assert!(
        from_binding
            .iter()
            .flatten()
            .any(|sample| sample.abs() > 1e-4)
    );
}
