// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::devices_editor::RackHostedRequest;
use ndms_plugins::{ApprovedBinary, BinaryFormat, PluginHost, PluginId, StagedBinary};
use ndms_racks::{Chain, Child, Payload, RackKind, RackState};
use ndms_session::{DeviceKind, RackEdit, RackHostedAddress};

fn fixture(variable: &str, id: &str) -> (PluginId, ApprovedBinary) {
    let path = std::path::PathBuf::from(std::env::var_os(variable).expect("self-built fixture"));
    (
        id.parse().unwrap(),
        StagedBinary::stage(BinaryFormat::Vst3, &path)
            .unwrap()
            .approve(),
    )
}

fn state(plugin: PluginId, binary: &ApprovedBinary, gain: f32) -> Vec<u8> {
    let worker = crate::playback::installed_worker("ndms-plugin-host").unwrap();
    let mut host =
        PluginHost::open_binary(&worker, plugin, binary, 48_000, Duration::from_secs(3)).unwrap();
    host.set_parameter(0, gain).unwrap();
    let state = host.save_state().unwrap();
    host.close().unwrap();
    state.as_bytes().to_vec()
}

fn rack_project(nested: bool, plugin: PluginId, state: Vec<u8>) -> (Harness, RackHostedRequest) {
    let mut ui = project(json!([]));
    let mut instrument = Child {
        plugin_id: plugin.to_string(),
        bypassed: true,
        payload: Payload::Bytes(state),
        ..Child::default()
    };
    if nested {
        let mut drum = RackState::empty(RackKind::Drum);
        drum.chains.push(Chain {
            instrument,
            trigger: 60,
            ..Chain::default()
        });
        instrument = Child {
            kind: 4,
            payload: Payload::Rack(Box::new(drum)),
            ..Child::default()
        };
    }
    let mut rack = RackState::empty(RackKind::Instrument);
    rack.chains.push(Chain {
        instrument,
        ..Chain::default()
    });
    let (doc, reference) = ProjectDocument::new()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    let doc = doc.with_manifest(json!({
        "formatVersion":39,"transport":{"bpm":120,"loopOn":true,"loopStart":0,"loopEnd":1,"metronomeOn":true},
        "tracks":[
            {"type":1,"name":"Rack","volume":0.0,"instrument":{"kind":3,"state":reference},
             "midiClips":[{"startBeat":1,"lengthBeats":1,"notes":[
                 {"pitch":60,"start":13./24000.,"length":56./24000.,"velocity":1.0},
                 {"pitch":60,"start":0.99,"length":0.01,"velocity":1.0}
             ]}]},
            {"type":0,"name":"Print"}
        ]
    })).unwrap();
    ui.app.workspace = Some(Workspace::new(doc, &ui.ctx, false));
    let session = &mut ui.app.workspace.as_mut().unwrap().session;
    let track = session.track_id(0).unwrap();
    let rack = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let address = RackHostedAddress {
        drum: nested.then_some(0),
        chain: 0,
        slot: None,
    };
    let edit = RackEdit::ActivateHostedChild {
        chain: 0,
        slot: None,
        plugin_id: plugin,
    };
    let command = if nested {
        Command::EditNestedDrumRack {
            rack,
            outer_chain: 0,
            edit,
        }
    } else {
        Command::EditRack { rack, edit }
    };
    session.apply(session.stamp(), &[command]).unwrap();
    let request = RackHostedRequest {
        stamp: session.stamp(),
        track,
        rack,
        rack_slot: None,
        address,
        plugin,
        enabled: true,
    };
    ui.app.revision_changed(&ui.ctx);
    ready(&mut ui);
    (ui, request)
}

fn freeze(ui: &mut Harness) {
    let session = &ui.workspace().session;
    ui.app.dispatch(
        Action::TrackFreeze(
            session.stamp(),
            crate::freeze::Edit::Freeze,
            vec![session.track_id(0).unwrap()],
        ),
        &ui.ctx,
    );
    finish(ui);
}

#[test]
#[ignore = "requires the self-built NDMS VST3 mode instrument and sibling ndms-plugin-host"]
fn f1858_freeze_restores_rack_instrument_offline_with_latency_and_tail() {
    let (id, binary) = fixture(
        "NDMS_TEST_VST3_MODE_NOTE",
        "vst3:4e444d53544553544e4f544556335431",
    );
    let saved = state(id, &binary, 0.25);
    for nested in [false, true] {
        let (mut ui, request) = rack_project(nested, id, saved.clone());
        let before = manifest(&ui).clone();
        let stamp = ui.workspace().session.stamp();
        freeze(&mut ui);
        assert_eq!(ui.workspace().session.stamp(), stamp);
        assert_eq!(manifest(&ui), &before);
        assert!(
            ui.app
                .notice
                .as_ref()
                .unwrap()
                .message
                .contains("unavailable for freeze")
        );
        let session = &ui.app.workspace.as_ref().unwrap().session;
        ui.app
            .playback
            .set_rack_hosted(session, request, Some(binary.clone()))
            .unwrap();
        freeze(&mut ui);
        let document = ui.workspace().session.document();
        let frozen = Frozen::read_track(document, 0, 48000.).unwrap_or_else(|error| {
            panic!(
                "{error:?}, {:?}",
                ui.app.notice.as_ref().map(|notice| &notice.message)
            )
        });
        assert_eq!(frozen.routing_latency(48000.), 80);
        let pcm = &frozen.audio.frames;
        assert_eq!(pcm.len(), 48000 + 96000);
        for (frame, sample) in pcm.iter().enumerate() {
            let active = (24093..24149).contains(&frame) || (47840..48080).contains(&frame);
            assert_eq!(
                *sample,
                [if active { -0.25 } else { 0.0 }; 2],
                "frame {frame}, nested {nested}"
            );
        }
        let dir = tempfile::tempdir().unwrap();
        let copy = dir.path().join("Frozen.nota");
        ndms_storage::save_as(document, &copy).unwrap();
        let reopened = ProjectDocument::open(&copy).unwrap();
        let restored = Frozen::read_track(&reopened, 0, 48000.).unwrap();
        assert_eq!(restored.routing_latency(48000.), 80);
        assert_eq!(restored.audio.frames, *pcm);
        let after = manifest(&ui).clone();
        ui.app.dispatch(Action::Undo, &ui.ctx);
        assert_eq!(manifest(&ui), &before);
        ui.app.dispatch(Action::Redo, &ui.ctx);
        assert_eq!(manifest(&ui), &after);
    }
}
