// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{self, Event, Modifiers, RawInput, Rect};
use ndms_engine::Renderer;
use ndms_project::{PreparedAudio, ProjectDocument};
use ndms_racks::{Chain, Child, RackKind, RackState};
use ndms_session::{Command, DeviceKind, ProjectSession};
use serde_json::json;

use super::super::{self as window, ChildAddress, ChildOpen, PageMode};
use crate::{
    devices_editor::{
        DeviceEditor,
        tests::{test_context, text_position},
    },
    playback::DeviceMeters,
    settings::Language,
};

fn utility_chain() -> Chain {
    Chain {
        name: "Lead FX".into(),
        effects: vec![
            Child {
                kind: 3,
                bypassed: true,
                ..Default::default()
            },
            Child {
                kind: 4,
                params: vec![
                    3., 0., 100., 0., 120., 0., 0., 0., 0., 0., 0., 0., 1., -6.0206, 1.,
                ],
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

fn press(
    session: &ProjectSession,
    stage: DeviceKind,
    outer_chain: Option<usize>,
    button: &str,
) -> Vec<Command> {
    let track = session.track_id(0).unwrap();
    let device = session.device_id(track, stage, 0).unwrap();
    let tracks = window::array(&session.document().manifest()["tracks"]);
    let parent = window::find_card(session, track, &tracks[0], device).unwrap();
    let ctx = test_context();
    ctx.set_embed_viewports(true);
    let mut editor = DeviceEditor::default();
    let stamp = session.stamp();
    let graph = ndms_realtime::GraphStamp {
        generation: stamp.generation,
        revision: stamp.revision,
    };
    let mut renderer = Renderer::prepare(session.document(), 48_000).unwrap();
    editor.device_meters = DeviceMeters::observe(&mut renderer, graph).unwrap();
    editor.open_child(
        &ctx,
        parent,
        window::Chain {
            session,
            track,
            tracks,
            node: &tracks[0],
            len: 1,
            language: Language::English,
        },
        ChildOpen {
            address: ChildAddress::Rack {
                outer_chain,
                chain: 0,
                stage: DeviceKind::Audio,
                slot: 1,
            },
            mode: PageMode::Gui,
        },
    );
    let mut draw = |events| {
        let mut commands = vec![];
        let out = ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 850.0),
                )),
                events,
                ..Default::default()
            },
            |ctx| {
                editor.show_window(
                    ctx,
                    session,
                    Language::English,
                    false,
                    &mut commands,
                    |_, _| {},
                )
            },
        );
        (out, commands)
    };
    draw(vec![]);
    draw(vec![]);
    let mut click = |label| {
        let pos = text_position(&draw(vec![]).0.shapes, label);
        let pointer = |pressed| Event::PointerButton {
            pos,
            pressed,
            button: egui::PointerButton::Primary,
            modifiers: Modifiers::NONE,
        };
        draw(vec![
            Event::PointerMoved(pos),
            pointer(true),
            pointer(false),
        ])
        .1
    };
    assert!(click("Levels").is_empty());
    assert!(click("Gain match").is_empty());
    renderer.process(&mut vec![[0.0; 2]; 24_000]);
    click(button)
}

#[test]
fn rack_child_utility_matches_its_own_measurement_and_reopens_with_the_saved_gain() {
    let mut rack = RackState::empty(RackKind::Audio);
    rack.chains.push(utility_chain());
    let clip = PreparedAudio::stage(
        std::sync::Arc::new(ndms_media::Audio {
            sample_rate: 48_000,
            frames: vec![[0.25; 2]; 96_000],
        }),
        2,
    )
    .unwrap();
    let (doc, state) = ProjectDocument::new()
        .with_prepared_audio_asset(clip.clone())
        .unwrap()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"] = json!([{"type":0, "devices":[{"builtinKind":5,"state":state}],
        "audioClips":[{"sample":clip.path(),"startBeat":0,"lengthFrames":96_000}]}]);
    let mut song = ProjectSession::new(doc.with_manifest(manifest).unwrap());
    let id = song
        .device_id(song.track_id(0).unwrap(), DeviceKind::Audio, 0)
        .unwrap();
    let commands = press(&song, DeviceKind::Audio, None, "Gain match");
    assert_eq!(commands.len(), 1);
    let stamp = song.stamp();
    song.apply(stamp, &commands).unwrap();
    assert!(song.apply(stamp, &commands).is_err());
    let matched = song.rack_state(id).unwrap();
    let gain = matched.chains[0].effects[1].params[0];
    assert!((gain - 6.0206).abs() < 0.001, "{gain}");
    assert_eq!(matched.chains[0].effects[0], rack.chains[0].effects[0]);
    assert!(press(&song, DeviceKind::Audio, None, "Gain match").is_empty());
    song.undo(song.stamp()).unwrap();
    assert_eq!(song.rack_state(id).unwrap(), rack);
    song.redo(song.stamp()).unwrap();
    assert_eq!(song.rack_state(id).unwrap(), matched);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rack.nota");
    ndms_storage::save_as(song.document(), &path).unwrap();
    let mut opened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    let id = opened
        .device_id(opened.track_id(0).unwrap(), DeviceKind::Audio, 0)
        .unwrap();
    assert_eq!(opened.rack_state(id).unwrap(), matched);
    let mut renderer = Renderer::prepare(opened.document(), 48_000).unwrap();
    let mut tap = vec![[0.; 2]; 24_000];
    renderer
        .process_track_tap(&mut vec![[0.; 2]; 24_000], 0, &mut tap)
        .unwrap();
    for v in tap.last().unwrap() {
        assert!((v - 0.5).abs() < 0.001, "{v}");
    }
    let reset = press(&opened, DeviceKind::Audio, None, "Reset");
    assert_eq!(reset.len(), 1);
    opened.apply(opened.stamp(), &reset).unwrap();
    assert_eq!(
        opened.rack_state(id).unwrap().chains[0].effects[1].params[0],
        0.
    );
    opened.undo(opened.stamp()).unwrap();
    assert_eq!(opened.rack_state(id).unwrap(), matched);
}

#[test]
fn rack_child_utility_matches_input_on_instrument_chains_and_drum_pads() {
    for (kind, outer) in [
        (RackKind::Instrument, None),
        (RackKind::Drum, None),
        (RackKind::Drum, Some(1)),
    ] {
        let mut rack = RackState::empty(kind);
        let mut part = utility_chain();
        part.instrument.kind = 0;
        part.trigger = 60;
        part.effects[1].params[12] = 0.;
        rack.chains.push(part);
        let (root, builtin) = if outer.is_some() {
            let mut root = RackState::empty(RackKind::Instrument);
            root.chains.push(Chain::default());
            root.chains.push(Chain {
                instrument: Child {
                    kind: 4,
                    payload: ndms_racks::Payload::Rack(Box::new(rack)),
                    ..Default::default()
                },
                ..Default::default()
            });
            (root, 3)
        } else {
            (rack, if kind == RackKind::Drum { 4 } else { 3 })
        };
        let (doc, state) = ProjectDocument::new()
            .with_plugin_state(&root.encode().unwrap())
            .unwrap();
        let mut manifest = doc.manifest().clone();
        manifest["tracks"] = json!([{"type":1,"instrument":{"kind":builtin,"state":state},
            "midiClips":[{"startBeat":0,"lengthBeats":2,"active":true,
                "notes":[{"pitch":60,"start":0,"length":1,"velocity":0.8}]}]}]);
        let mut song = ProjectSession::new(doc.with_manifest(manifest).unwrap());
        let id = song
            .device_id(song.track_id(0).unwrap(), DeviceKind::Instrument, 0)
            .unwrap();
        let commands = press(&song, DeviceKind::Instrument, outer, "Gain match");
        assert_eq!(commands.len(), 1, "{kind:?} outer={outer:?}");
        song.apply(song.stamp(), &commands).unwrap();
        let after = song.rack_state(id).unwrap();
        let target = outer.map_or(&after, |i| {
            after.chains[i].instrument.payload.rack().unwrap()
        });
        assert!(target.chains[0].effects[1].params[0].abs() < 0.001);
        song.undo(song.stamp()).unwrap();
        assert_eq!(song.rack_state(id).unwrap(), root);
        song.redo(song.stamp()).unwrap();
        assert_eq!(song.rack_state(id).unwrap(), after);
    }
}
