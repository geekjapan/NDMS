// SPDX-License-Identifier: AGPL-3.0-only

use ndms_racks::{Chain, Child, Payload, RackKind, RackState, grouping::DRUM_BASE};
use ndms_session::preset::GrainSource;

use super::{Action, DesktopTest, Language, ProjectDocument, json, project};

fn grain_window(host: Option<i32>) -> DesktopTest {
    let nested = host == Some(DRUM_BASE);
    let mut rack = RackState::empty(if nested {
        RackKind::Drum
    } else {
        RackKind::Instrument
    });
    rack.chains.push(Chain {
        name: "Lead grain".into(),
        trigger: if nested { 36 } else { -1 },
        instrument: Child {
            kind: 10,
            ..Child::default()
        },
        ..Chain::default()
    });
    if nested {
        let mut parent = RackState::empty(RackKind::Instrument);
        parent.chains.push(Chain {
            name: "Percussion".into(),
            instrument: Child {
                kind: 4,
                payload: Payload::Rack(Box::new(rack)),
                ..Child::default()
            },
            ..Chain::default()
        });
        rack = parent;
    }
    let (doc, state) = project()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    let mut manifest = doc.manifest().clone();
    let instrument = if host.is_some() {
        json!({"kind":3, "state":state})
    } else {
        json!({"kind":10})
    };
    manifest["tracks"].as_array_mut().unwrap().push(json!({
        "type":1,"name":"Keys","instrument":instrument,
        "midiClips":[{"startBeat":0,"lengthBeats":2,"active":true,
            "notes":[{"pitch":if nested {36} else {60},"start":0,"length":1,"velocity":0.8}]}]
    }));
    let mut test = DesktopTest::with_project(doc.with_manifest(manifest).unwrap());
    test.app.settings.current.language = Language::English;
    let track = test.session().track_id(2).unwrap();
    test.dispatch(vec![Action::SelectTrack(track)]);
    if host.is_some() {
        test.open_control("Instrument Rack");
        if nested {
            test.open_control("Percussion");
            test.open_control("Drum Rack: Dedicated device editor");
            test.until_visible("Dock device editor");
            test.open_control("Chain");
        } else {
            test.open_control("Lead grain");
        }
        test.open_control("Grain: Device parameters");
        // A device of the drum rack's window has its own window beside it.
        test.until_windows(1 + usize::from(nested));
    } else {
        test.open_control("Grain: Open this device in a separate window");
    }
    test.until_visible("Dock device editor");
    test
}

fn play(doc: &ProjectDocument) -> Vec<[f32; 2]> {
    let frames = ndms_engine::Renderer::prepare(doc, 48_000)
        .unwrap()
        .render(24_000, 128)
        .unwrap()
        .frames;
    assert!(frames.iter().flatten().all(|v| v.is_finite()));
    assert!(frames.iter().flatten().any(|v| v.abs() > 1e-5));
    frames
}

fn select_grain_preset(host: Option<i32>) {
    let mut test = grain_window(host);
    let mut previous = None;
    for (preset, source, root) in [
        ("Warm Ensemble", GrainSource::SawEnsemble, 48),
        ("Slow Bloom", GrainSource::SawEnsemble, 48),
        ("Glass Pad", GrainSource::GlassPad, 60),
    ] {
        let before = test.session().document().manifest().clone();
        let actions = if previous.is_none() {
            assert!(test.click_text("Init").is_empty());
            test.click_text(preset)
        } else {
            let (_, next) = test.until_visible("Next preset");
            test.press(next)
        };
        assert_eq!(actions.len(), 1);
        test.dispatch(actions);
        test.until_visible("Dock device editor");
        let doc = test.session().document();
        let instrument = &doc.manifest()["tracks"][2]["instrument"];
        let row = if let Some(host) = host {
            let rows = instrument["rackGrainSamples"]
                .as_array()
                .expect("missing Grain source");
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0]["deviceIndex"], host);
            assert_eq!(rows[0]["chain"], 0);
            &rows[0]
        } else {
            &instrument["sampler"]
        };
        assert_eq!(GrainSource::from_sampler(row), Some(source));
        assert_eq!(row["rootNote"], root);
        let selected = play(doc);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("grain.nota");
        ndms_storage::save_as(doc, &path).unwrap();
        assert!(play(&ProjectDocument::open(&path).unwrap()) == selected);
        test.dispatch(vec![Action::Undo]);
        assert_eq!(test.session().document().manifest(), &before);
        if let Some(previous) = previous {
            assert!(selected != previous);
            assert!(play(test.session().document()) == previous);
        }
        test.dispatch(vec![Action::Redo]);
        assert!(play(test.session().document()) == selected);
        previous = Some(selected);
    }
}

#[test]
fn grain_track_init_resets_controls_but_keeps_the_saved_sample() {
    let mut test = grain_window(None);
    assert!(test.click_text("Init").is_empty());
    let actions = test.click_text("Warm Ensemble");
    test.dispatch(actions);
    test.until_visible("Dock device editor");
    let before = test.session().document().manifest().clone();
    let sample = &before["tracks"][2]["instrument"]["sampler"];
    assert_eq!(
        GrainSource::from_sampler(sample),
        Some(GrainSource::SawEnsemble)
    );
    assert!(test.click_text("Warm Ensemble").is_empty());
    let reset = test.click_text("Init");
    assert_eq!(reset.len(), 1);
    test.dispatch(reset);
    let doc = test.session().document();
    let instrument = &doc.manifest()["tracks"][2]["instrument"];
    assert_eq!(instrument["sampler"], *sample);
    assert!(instrument.get("preset").is_none());
    assert_eq!(
        ndms_instruments::read_parameter_values(doc, instrument).unwrap(),
        ndms_instruments::parameter_values(10, None).unwrap()
    );
    let audio = play(doc);
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("grain-init.nota");
    ndms_storage::save_as(doc, &path).unwrap();
    let reopened = ProjectDocument::open(&path).unwrap();
    let saved = &reopened.manifest()["tracks"][2]["instrument"]["sampler"];
    assert!(saved["sample"].as_str().unwrap().starts_with("samples/"));
    for key in ["rootNote", "ndmsPreparedSample", "ndmsGrainSource"] {
        assert_eq!(saved[key], sample[key]);
    }
    assert_eq!(play(&reopened), audio);
    test.dispatch(vec![Action::Undo]);
    assert_eq!(*test.session().document().manifest(), before);
    test.dispatch(vec![Action::Redo]);
    assert_eq!(play(test.session().document()), audio);
}

#[test]
fn grain_track_window_recalls_source_and_controls_together() {
    select_grain_preset(None);
}

#[test]
fn grain_rack_window_recalls_source_and_controls_together() {
    select_grain_preset(Some(-1));
}

#[test]
fn grain_nested_window_recalls_source_and_controls_together() {
    select_grain_preset(Some(DRUM_BASE));
}
