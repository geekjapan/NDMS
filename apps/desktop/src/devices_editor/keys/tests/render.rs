// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

fn strike(session: &ProjectSession) -> [[f32; 2]; 1024] {
    use ndms_midi::{MidiEvent, MidiEventKind};
    let doc = session.document();
    let mut keys =
        ndms_instruments::Instrument::prepare(doc, &doc.manifest()["tracks"][0], 48_000).unwrap();
    keys.set_transport(0., 24_000., false);
    let event = |frame_offset, kind| MidiEvent {
        frame_offset,
        track: 0,
        role: 0,
        channel: 0,
        kind,
    };
    let mut output = [[0.; 2]; 1024];
    keys.process(
        &mut output,
        &[
            event(
                0,
                MidiEventKind::NoteOn {
                    note_id: 1,
                    pitch: 57,
                    velocity: ndms_midi::normalized_velocity(91),
                },
            ),
            event(
                256,
                MidiEventKind::NoteOff {
                    note_id: 1,
                    pitch: 57,
                    velocity: 0,
                },
            ),
        ],
    );
    output
}

#[test]
fn f1264_mcp_keys_edit_survives_desktop_history_save_and_playback() {
    use crate::{Desktop, Workspace, mcp_host};

    let dir = tempfile::tempdir().unwrap();
    let ctx = editor::test_context();
    let mut app = Desktop::empty(Some(dir.path()), vec![]);
    let initial = Harness::new("keys/Mk I Stage");
    let before = strike(&initial.session);
    app.workspace = Some(Workspace::new(
        initial.session.document().clone(),
        &ctx,
        false,
    ));
    app.mcp.toolsets = "instruments".into();
    app.mcp.port = 0;
    app.start_mcp(&ctx);
    let call = |app: &mut Desktop, name, mut args: Value| {
        if name == "set_device_params" || name == "get_device_state" {
            let track = app.workspace.as_ref().unwrap().session.track_id(0).unwrap();
            args["device"] = json!({"track":track, "chain":"instrument"});
        }
        let reply = mcp_host::test_call(app, &ctx, name, args, |_| {});
        assert_eq!(reply["result"]["isError"], false, "{reply}");
        serde_json::from_str::<Value>(reply["result"]["content"][0]["text"].as_str().unwrap())
            .unwrap()
    };
    let read = |app: &mut Desktop| call(app, "get_device_state", json!({"raw":true}));
    let original = read(&mut app);
    let edited = call(
        &mut app,
        "set_device_params",
        json!({
            "values":{"model":"Reed","symmetryPercent":-40,"hardnessPercent":77,"voices":16,
                "cabinet":"Suitcase","tremolo":"stereo","tremoloRate":"1/8T","pedal":true},
            "raw":[{"id":"noise","value":0.125}]
        }),
    );
    let saved = read(&mut app);
    assert_eq!(edited["readouts"], saved["readouts"]);
    let pcm = strike(&app.workspace.as_ref().unwrap().session);
    assert!(pcm != before && pcm.iter().flatten().any(|s| s.abs() > 0.01));
    assert_eq!(call(&mut app, "undo", json!({})), true);
    assert_eq!(read(&mut app), original);
    assert!(strike(&app.workspace.as_ref().unwrap().session) == before);
    assert_eq!(call(&mut app, "redo", json!({})), true);
    assert_eq!(read(&mut app), saved);
    let path = dir.path().join("Keys.nota");
    let session = &app.workspace.as_ref().unwrap().session;
    assert!(strike(session) == pcm);
    ndms_storage::save_as(session.document(), &path).unwrap();
    app.workspace = Some(Workspace::new(
        ProjectDocument::open(&path).unwrap(),
        &ctx,
        false,
    ));
    assert_eq!(read(&mut app), saved);
    app.stop_mcp();
    let mut ui = Harness::from_session(app.workspace.take().unwrap().session);
    assert!(strike(&ui.session) == pcm);
    ui.height = 940.;
    let sound = ui.frame(vec![]).0;
    for label in ["Pickup · Reed", "77%", "Pedal ↓", "Voices 0/16"] {
        editor::text_position(&sound, label);
    }
    ui.pick("FX");
    let fx = ui.frame(vec![]).0;
    editor::text_position(&fx, "2×12″ wood");
    editor::text_position(&fx, "preamp → trem → — → — → Suitcase");
}

#[test]
fn f1264_saved_model_strikes_match_native_keys_before_and_after_release() {
    let mut ui = Harness::new("keys/Mk I Stage");
    let dir = tempfile::tempdir().unwrap();
    // Keys.cpp at ea4778c2, 48 kHz, MIDI 57 at 91/127, released at frame 256.
    for (name, reference) in [
        (
            "Suitcase",
            [0.04385188, 0.006605697, 0.01147086, 0.222188, -0.1515445],
        ),
        (
            "Reed",
            [0.0158471, 0.1459722, 0.1473806, 0.1496815, -0.2718044],
        ),
        (
            "Clav",
            [0.009358662, 0.1498212, 0.1517536, 0.08659868, -0.06200115],
        ),
        (
            "Tine",
            [0.04346335, 0.04327345, 0.04718696, 0.1925232, -0.1752664],
        ),
    ] {
        let before = strike(&ui.session);
        ui.pick(name);
        let pcm = strike(&ui.session);
        for (i, expected) in [73, 255, 256, 511, 1023].into_iter().zip(reference) {
            for sample in pcm[i] {
                assert!(
                    (sample - expected).abs() <= 5e-5,
                    "{name} {i} {sample} vs {expected}"
                );
            }
        }
        ui.session.undo(ui.session.stamp()).unwrap();
        assert!(strike(&ui.session) == before);
        ui.session.redo(ui.session.stamp()).unwrap();
        assert!(strike(&ui.session) == pcm);
        let path = dir.path().join(format!("{name}.nota"));
        ndms_storage::save_as(ui.session.document(), &path).unwrap();
        let reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
        assert_eq!(values(&reopened), values(&ui.session));
        assert!(strike(&reopened) == pcm);
    }
}

#[test]
fn f1264_factory_modulation_matches_native_keys_in_both_channels() {
    for (name, frame, reference) in [
        ("keys/Tine Bells", 722, [0.1589425, 0.2543545]),
        ("keys/Fast Pan", 1023, [-0.07742155, -0.150544]),
        ("keys/Phase Ninety", 1023, [-0.1890315, -0.03311726]),
    ] {
        let mut ui = Harness::new(name);
        assert!(ui.frame(vec![]).1.is_empty());
        let pcm = strike(&ui.session);
        for (actual, expected) in pcm[frame].into_iter().zip(reference) {
            assert!(
                (actual - expected).abs() <= 5e-5,
                "{name} {actual} vs {expected}"
            );
        }
    }
}

fn observe(ui: &mut Harness) -> ndms_engine::Renderer {
    let stamp = ui.session.stamp();
    let graph = ndms_realtime::GraphStamp {
        generation: stamp.generation,
        revision: stamp.revision,
    };
    let mut renderer = ndms_engine::Renderer::prepare(ui.session.document(), 48_000).unwrap();
    ui.editor.device_meters = crate::playback::DeviceMeters::observe(&mut renderer, graph).unwrap();
    renderer
}

#[test]
fn f1264_tremolo_indicator_tracks_the_playing_stereo_pan_and_centres_in_mono() {
    use ndms_engine::LiveMidiEvent;
    use ndms_midi::{MidiEvent, MidiEventKind};
    let mut ui = Harness::new("keys/Fast Pan");
    ui.height = 940.;
    ui.pick("FX");
    let pan = |frame: &[ClippedShape], label| {
        let graph = bounds(frame, 46.);
        editor::text_position(frame, label);
        frame
            .iter()
            .find_map(|shape| match &shape.shape {
                Shape::Circle(point) if graph.contains(point.center) => {
                    Some(point.center.x - graph.center().x)
                }
                _ => None,
            })
            .expect("tremolo pan indicator")
    };
    assert!(pan(&ui.frame(vec![]).0, "L R").abs() < 0.5);
    let mut renderer = observe(&mut ui);
    renderer
        .queue_live_midi(&[LiveMidiEvent::new(MidiEvent {
            frame_offset: 0,
            track: 0,
            role: 0,
            channel: 0,
            kind: MidiEventKind::NoteOn {
                note_id: 1,
                pitch: 57,
                velocity: 0.5,
            },
        })])
        .unwrap();
    let mut block = [[0.; 2]; 128];
    for _ in 0..12 {
        renderer.process_live_preview(&mut block, None);
    }
    assert!(pan(&ui.frame(vec![]).0, "L R") > 10.);
    for _ in 0..28 {
        renderer.process_live_preview(&mut block, None);
    }
    assert!(pan(&ui.frame(vec![]).0, "L R") < -10.);
    ui.pick("Mono");
    assert!(pan(&ui.frame(vec![]).0, "mono").abs() < 0.5);
}

#[test]
fn f1264_voice_pool_and_pedal_follow_the_renderer_and_ignore_stale_meters() {
    use ndms_engine::LiveMidiEvent;
    use ndms_midi::{MidiEvent, MidiEventKind};
    let mut ui = Harness::new("keys/Mk I Stage");
    ui.height = 940.;
    let event = |kind| {
        LiveMidiEvent::new(MidiEvent {
            frame_offset: 0,
            track: 0,
            role: 0,
            channel: 0,
            kind,
        })
    };
    let cc = |value| {
        event(MidiEventKind::ControlChange {
            controller: 64,
            value,
        })
    };
    for (label, limit) in [("8", 8), ("16", 16), ("64", 64), ("32", 32)] {
        let before = values(&ui.session);
        ui.pick(label);
        let after = values(&ui.session);
        ui.session.undo(ui.session.stamp()).unwrap();
        assert_eq!(values(&ui.session), before);
        ui.session.redo(ui.session.stamp()).unwrap();
        assert_eq!(values(&ui.session), after);

        let mut renderer = observe(&mut ui);
        let mut block = [[0.; 2]; 128];
        let notes: Vec<_> = (32..=32 + limit)
            .map(|pitch| {
                event(MidiEventKind::NoteOn {
                    pitch,
                    note_id: u64::from(pitch),
                    velocity: 0.5,
                })
            })
            .collect();
        renderer.queue_live_midi(&notes).unwrap();
        renderer.process_live_preview(&mut block, None);
        assert!(block.iter().flatten().any(|s| s.abs() > 1e-5));
        editor::text_position(&ui.frame(vec![]).0, &format!("Voices {limit}/{limit}"));

        renderer.queue_live_midi(&[cc(127)]).unwrap();
        renderer.process_live_preview(&mut block, None);
        let pitch = 32 + limit;
        renderer
            .queue_live_midi(&[event(MidiEventKind::NoteOff {
                pitch,
                note_id: u64::from(pitch),
                velocity: 0,
            })])
            .unwrap();
        renderer.process_live_preview(&mut block, None);
        let sustained = ui.frame(vec![]).0;
        editor::text_position(&sustained, "Pedal ↓");
        editor::text_position(&sustained, "1 held by pedal");
        assert_eq!(values(&ui.session), after);
        renderer.queue_live_midi(&[cc(0)]).unwrap();
        renderer.process_live_preview(&mut block, None);
        let released = ui.frame(vec![]).0;
        editor::text_position(&released, "Pedal");
        editor::text_position(&released, "1 ringing out");
        ui.pick("CC64");
        assert_eq!(values(&ui.session)[index("pedal")], 1.);
        let changed = ui.frame(vec![]).0;
        editor::text_position(&changed, "Pedal ↓");
        editor::text_position(&changed, &format!("Voices 0/{limit}"));
        ui.session.undo(ui.session.stamp()).unwrap();
        assert_eq!(values(&ui.session), after);
    }
}
