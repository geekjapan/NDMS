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
fn midi_effects_receive_the_phrase_that_shows_what_they_do() {
    // PresetAudition.cs 323-337.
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
    assert!(
        held.len() == 8
            && held[..4].iter().all(|note| note["start"] == 0.0)
            && held[4..].iter().all(|note| note["start"] == 4.0)
    );
    assert_eq!(notes(Chord).len(), 8);
    let scale = notes(Scale);
    assert!(
        scale.len() == 16
            && scale[..13]
                .windows(2)
                .all(|pair| pair[1]["pitch"].as_i64().unwrap()
                    - pair[0]["pitch"].as_i64().unwrap()
                    == 1)
    );
    let lengths = notes(NoteLength);
    assert!(lengths.len() == 10 && lengths[1]["length"] != lengths[2]["length"]);
    let ramp = notes(Velocity);
    assert!(
        ramp.len() == 16
            && ramp[..8]
                .windows(2)
                .all(|pair| pair[0]["velocity"].as_f64() < pair[1]["velocity"].as_f64())
    );
    let repeat = notes(Random);
    assert!(
        repeat.len() == 16
            && repeat[0]["pitch"] == repeat[6]["pitch"]
            && repeat
                .windows(2)
                .all(|pair| pair[0]["start"].as_f64() < pair[1]["start"].as_f64())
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

#[test]
fn changing_selection_before_dispatch_cancels_the_queued_preview_even_with_the_same_name() {
    check_cancel_on_move(|| {
        ["aurora/Warm Pad", "pentad/Warm Pad"].map(|id| {
            rows::Item::Factory(factory_catalog().iter().find(|row| row.id == id).unwrap())
        })
    });
}

#[test]
fn fresh_drum_devices_and_explicit_kit_rows_keep_distinct_selections() {
    let kit = ndms_instruments::factory_kits::factory_kits()
        .iter()
        .find(|kit| kit.id == "kompakt")
        .unwrap();
    for (kind, name) in [(4, "Drum Rack"), (12, "Rhythm")] {
        check_cancel_on_move(|| {
            [
                rows::Item::Builtin(name.into(), DeviceKind::Instrument, kind),
                rows::Item::Kit(kit, kind == 12),
            ]
        });
    }
}

fn check_cancel_on_move(items: impl Fn() -> [rows::Item; 2]) {
    use super::super::BrowserState;
    let ctx = Context::default();
    let mut browser = BrowserState::default();
    let mut session = ProjectSession::new(ProjectDocument::new());
    let generation = session.stamp().generation;
    browser.sync_preset_preview_generation(generation);
    let mut select = |index: usize, manual: bool| {
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let mut rows = rows::Rows::new(None);
                for (i, item) in items().into_iter().enumerate() {
                    rows.items.push((ui.id().with(i), item));
                }
                let id = rows.items[index].0;
                rows.selection = Some(id);
                rows.manual = manual.then_some(id);
                browser.select_preview_row(ui, rows, generation, false);
            });
        });
    };
    select(0, true);
    select(1, false);
    browser
        .pump_with_audition(&ctx, &mut session, None, 0., |_, _| {
            panic!("the previous row played after the selection moved");
        })
        .unwrap();
    assert!(browser.audition.is_none());
}

#[test]
fn pre_cancelled_plans_stop_before_resolving_sources() {
    let cancelled = AtomicBool::new(true);
    let missing = tempfile::tempdir().unwrap().path().join("missing.wav");
    for preview in [
        DevicePreview::builtin("Synth", DeviceKind::Instrument, 0).unwrap(),
        DevicePreview::builtin("Scale", DeviceKind::Midi, 2).unwrap(),
        DevicePreview::builtin("Utility", DeviceKind::Audio, 4).unwrap(),
        DevicePreview::kit("Kit", "missing", true),
    ] {
        let plan = Plan::new(
            preview,
            Demo::Sample,
            Some(SampleInput::new(missing.clone())),
        );
        assert!(matches!(plan.render(&cancelled), Err(error) if error == "Audition cancelled."));
    }
}

#[test]
fn effects_switch_between_a_kit_pad_and_an_approved_file_with_the_same_name() {
    use super::super::{BrowserState, kit_samples::Sound};
    use std::path::Path;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let key = Path::new("Nota Kits/Volta/Kick.wav");
    let file = root.join(key);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    Audio {
        sample_rate: SAMPLE_RATE,
        frames: vec![[0.1; 2]; 4_800],
    }
    .write_wav(&file)
    .unwrap();
    let original = std::fs::read(&file).unwrap();
    let ctx = Context::default();
    let mut browser = BrowserState::default();
    browser.preferences.roots.push(root);
    browser.preferences.preset_preview.demo = Demo::Sample;
    let play = |browser: &mut BrowserState, path: &Path| {
        browser.select_sample(Some(path.to_owned()));
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let mut rows = rows::Rows::new(None);
                let id = ui.id();
                rows.selection = Some(id);
                rows.items.push((
                    id,
                    rows::Item::Builtin("Utility".into(), DeviceKind::Audio, 4),
                ));
                browser.select_preview_row(ui, rows, 1, false);
            });
        });
        browser.preset_preview.current.clone().unwrap().unwrap()
    };
    let render = |plan: Plan| plan.render(&AtomicBool::new(false)).unwrap().frames;
    let external = play(&mut browser, &file);
    assert_eq!(external.sample.as_ref().unwrap().name(), "Kick.wav");
    let expected = render(external);
    let pad = play(&mut browser, key);
    assert_eq!(pad.sample.as_ref().unwrap().name(), "Volta · Kick.wav");
    let audio = Sound::find(key).unwrap().render().0;
    let patch = DeviceKind::Audio.builtin_parameter_defaults(4).unwrap();
    let utility = PresetPatch::from_values(DeviceKind::Audio, 4, &patch).unwrap();
    let actual = render(pad);
    assert!(actual != expected);
    assert!(
        actual
            == render_audio_effect(utility, audio, &AtomicBool::new(false))
                .unwrap()
                .frames
    );
    assert!(render(play(&mut browser, &file)) == expected);
    browser.preferences.roots.clear();
    let revoked = play(&mut browser, &file);
    assert_eq!(revoked.demo, Demo::Pop);
    assert!(revoked.sample.is_none());
    assert_eq!(std::fs::read(file).unwrap(), original);
}

#[test]
fn f1817_midi_effects_play_through_the_short_keys_sound() {
    let mut keys = ndms_instruments::parameter_values(0, None).unwrap();
    keys[..8].copy_from_slice(&[0.667, 0.0, 0.55, 0.5, 0.35, 0.7, 0.1, 0.8]);
    keys[9] = 0.4;
    keys[16] = 0.8;

    for effect in ndms_midi_effects::MidiEffectKind::ALL {
        let kind = effect as i32;
        let params = DeviceKind::Midi.builtin_parameter_defaults(kind).unwrap();
        let patch = PresetPatch::from_values(DeviceKind::Midi, kind, &params).unwrap();
        let excerpt = preset_excerpt(patch).unwrap();
        let session = ProjectSession::new(excerpt.document);
        let track = session.track_id(0).unwrap();
        let (host, values) =
            ndms_session::preset::capture(&session, track, DeviceKind::Instrument, 0).unwrap();
        assert_eq!(host, 0);
        assert_eq!(values, keys, "MIDI effect {kind}");
    }
}
