// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{self, Event, Modifiers, RawInput, Rect};
use ndms_engine::Renderer;
use ndms_project::ProjectDocument;
use ndms_racks::{Chain, Child, Payload, RackKind, RackState};
use ndms_session::{DeviceKind, ProjectSession, TrackId};
use serde_json::json;

use super::super::{self as window, ChildAddress, ChildOpen, PageMode};
use crate::{
    devices_editor::{
        DeviceEditor, EffectRequest,
        tests::{test_context, text_position},
    },
    playback::DeviceMeters,
    settings::Language,
};

fn loop_state() -> Vec<u8> {
    let mut bytes = Vec::new();
    for word in [1, 48_000, 2, 1, 1_i32] {
        bytes.extend(word.to_le_bytes());
    }
    bytes.extend([0; 12]);
    for sample in [0.25_f32, 0.5, -0.25, 0.125] {
        bytes.extend(sample.to_le_bytes());
    }
    bytes
}

fn session(on_master: bool, state: Vec<u8>) -> ProjectSession {
    let mut rack = RackState::empty(RackKind::Audio);
    let fx = |kind, payload| Child {
        kind,
        payload: Payload::Bytes(payload),
        ..Child::default()
    };
    rack.chains.push(Chain {
        effects: vec![fx(4, Vec::new()), fx(15, state)],
        ..Chain::default()
    });
    let (doc, state) = ProjectDocument::new()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    let host = json!([{"builtinKind": 5, "state": state}]);
    let (devices, master) = if on_master {
        (json!([]), host)
    } else {
        (host, json!([]))
    };
    ProjectSession::new(
        doc.with_manifest(json!({
            "formatVersion": 39,
            "tracks": [{"type": 0, "devices": devices}],
            "master": {"devices": master}
        }))
        .unwrap(),
    )
}

/// Opens the Strata window of the first rack and clicks one control.
fn click(session: &ProjectSession, track: TrackId, running: bool, button: &str) -> EffectRequest {
    let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    let manifest = session.document().manifest();
    let tracks = window::array(&manifest["tracks"]);
    let node = if track == TrackId::MASTER {
        &manifest["master"]
    } else {
        &tracks[0]
    };
    let parent = window::find_card(session, track, node, device).unwrap();
    let ctx = test_context();
    ctx.set_embed_viewports(true);
    let mut editor = DeviceEditor::default();
    let stamp = session.stamp();
    if running {
        let graph = ndms_realtime::GraphStamp {
            generation: stamp.generation,
            revision: stamp.revision,
        };
        let mut renderer = Renderer::prepare(session.document(), 48_000).unwrap();
        editor.device_meters = DeviceMeters::observe(&mut renderer, graph).unwrap();
    }
    editor.open_child(
        &ctx,
        parent,
        window::Chain {
            session,
            track,
            tracks,
            node,
            len: 1,
            language: Language::English,
        },
        ChildOpen {
            address: ChildAddress::Rack {
                outer_chain: None,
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
        assert!(commands.is_empty());
        out
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let labels = |shapes: &[egui::epaint::ClippedShape]| {
        shapes.iter().any(|shape| {
            matches!(&shape.shape, egui::Shape::Text(text) if text.galley.job.text == button)
        })
    };
    let mut frame = draw(vec![]);
    while !labels(&frame.shapes) && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(5));
        frame = draw(vec![]);
    }
    frame = draw(vec![]);
    let pos = text_position(&frame.shapes, button);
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
    ]);
    let target = editor.effect_request.take().unwrap();
    assert_eq!(
        (target.stamp, target.track, target.device, target.slot),
        (stamp, track, device, 0)
    );
    match target.request {
        EffectRequest::RackStrata {
            target,
            rack,
            bypassed,
            action,
        } => {
            let strata = ndms_session::StrataTarget::Rack {
                rack: device,
                outer_chain: None,
                chain: 0,
                slot: 1,
            };
            let address = ndms_engine::RackAddress::Audio(0);
            assert_eq!((target, rack, bypassed), (strata, address, false));
            EffectRequest::DeviceAction(action)
        }
        EffectRequest::ExportChild(request) => *request,
        _ => panic!("the window must address the Strata inside the rack"),
    }
}

#[test]
fn rack_strata_window_records_shows_the_saved_loop_and_exports_it() {
    for on_master in [false, true] {
        let song = session(on_master, Vec::new());
        let track = if on_master {
            TrackId::MASTER
        } else {
            song.track_id(0).unwrap()
        };
        let EffectRequest::DeviceAction(record) =
            click(&song, track, true, "Record\nstart the loop")
        else {
            panic!("Record must reach the processor");
        };
        assert_eq!((record.id, record.index, record.value), (0, 0, 0.0));
    }

    let stored = session(true, loop_state());
    let EffectRequest::DeviceAction(clear) = click(&stored, TrackId::MASTER, false, "Clear") else {
        panic!("Clear must reach the saved loop");
    };
    assert_eq!(clear.id, 5);
    let EffectRequest::ExportWavePrepared(_, prepare) =
        click(&stored, TrackId::MASTER, false, "Export loop as WAV")
    else {
        panic!("the saved loop must export");
    };
    let audio = prepare().unwrap();
    assert_eq!(audio.sample_rate, 48_000);
    assert_eq!(audio.frames, [[0.25, 0.5], [-0.25, 0.125]]);
}
