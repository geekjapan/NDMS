// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use ndms_session::preset::factory_catalog;

#[test]
fn instrument_input_uses_both_category_and_name_in_priority_order() {
    let row = factory_catalog()
        .iter()
        .find(|row| row.id == "aurora/Shimmer Arp")
        .unwrap();
    assert_eq!(row.category, "Leads");
    let factory = rows::Item::Factory(row).preview(&[]).unwrap();
    let patch = row.patch(false).unwrap();
    let play = |preview| {
        Plan::new(preview, Demo::Auto, None)
            .render(&AtomicBool::new(false))
            .unwrap()
            .frames
    };
    let rendered = play(factory);
    let held = play(DevicePreview::preset("Generative", patch.clone()));
    let lead = play(DevicePreview::preset("Lead", patch));
    assert!(rendered == held, "the name must override the Leads folder");
    assert!(rendered != lead);
}

#[test]
fn midi_effects_receive_a_chord_a_single_root_or_controlled_test_pulses() {
    use ndms_midi_effects::MidiEffectKind::*;

    let notes = |kind| {
        let params = ndms_midi_effects::parameter_values(&json!({"kind": kind as u8})).unwrap();
        let preset = serde_json::from_value::<super::super::presets::Preset>(json!({
            "name": "Bass pad", "family": "Midi", "kind": kind as u8, "params": params,
        }))
        .unwrap();
        let excerpt = preset_excerpt(preset.audition_patch().unwrap()).unwrap();
        excerpt.document.manifest()["tracks"][0]["midiClips"][0]["notes"]
            .as_array()
            .unwrap()
            .clone()
    };
    let held = notes(Arpeggiator);
    assert!(held.len() >= 3 && held.iter().all(|note| note["start"] == 0.0));
    assert_eq!(notes(Chord).len(), 1);
    let scale = notes(Scale);
    assert!(
        scale.len() >= 2
            && scale
                .windows(2)
                .all(|pair| pair[1]["pitch"].as_i64().unwrap()
                    - pair[0]["pitch"].as_i64().unwrap()
                    == 1)
    );
    let lengths = notes(NoteLength);
    assert!(lengths.len() >= 2 && lengths[0]["length"] != lengths[1]["length"]);
    let ramp = notes(Velocity);
    assert!(
        ramp.len() >= 3
            && ramp
                .windows(2)
                .all(|pair| pair[0]["velocity"].as_f64() < pair[1]["velocity"].as_f64())
    );
    let repeat = notes(Random);
    assert!(
        repeat.len() >= 3
            && repeat
                .windows(2)
                .all(|pair| pair[0]["pitch"] == pair[1]["pitch"]
                    && pair[0]["start"].as_f64() < pair[1]["start"].as_f64())
    );
}

#[test]
fn devices_that_cannot_sound_alone_do_not_offer_play() {
    for (stage, code) in [
        (DeviceKind::Instrument, 3),
        (DeviceKind::Instrument, 19),
        (DeviceKind::Instrument, 20),
        (DeviceKind::Audio, 5),
        (DeviceKind::Audio, 28),
        (DeviceKind::Midi, 6),
        (DeviceKind::Midi, 7),
    ] {
        assert!(!DevicePreview::supports(stage, code), "{stage:?} {code}");
    }
}
