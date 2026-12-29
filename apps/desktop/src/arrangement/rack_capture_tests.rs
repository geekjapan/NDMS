// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::devices_editor::RackHostedRequest;
use ndms_plugins::{ApprovedBinary, PluginHost, PluginId, StagedBinary};
use ndms_racks::{Chain, Child, Payload, RackKind, RackState};
use ndms_session::{DeviceKind, RackEdit, RackHostedAddress};

fn fixture(variable: &str, id: &str) -> (PluginId, ApprovedBinary) {
    let id: PluginId = id.parse().unwrap();
    let path = std::path::PathBuf::from(std::env::var_os(variable).expect("self-built fixture"));
    (
        id,
        StagedBinary::stage(id.binary_format().unwrap(), &path)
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
    rack_with_effects(nested, plugin, state, Vec::new())
}

fn rack_with_effects(
    nested: bool,
    plugin: PluginId,
    state: Vec<u8>,
    effects: Vec<Child>,
) -> (Harness, RackHostedRequest) {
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
            effects,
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
                .contains("Approve active rack plug-ins")
        );
        approve(&mut ui, request, binary.clone());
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

fn paste(ui: &mut Harness) {
    let stamp = ui.workspace().session.stamp();
    ui.app.dispatch(Action::PasteBounced(stamp, None), &ui.ctx);
    assert!(ui.app.freeze.is_some());
    finish(ui);
}

fn assert_blocked(ui: &mut Harness, expected: &str) {
    let stamp = ui.workspace().session.stamp();
    let before = manifest(ui).clone();
    for operation in [freeze, paste] {
        operation(ui);
        let message = &ui.app.notice.as_ref().unwrap().message;
        assert!(message.contains(expected), "{message}");
        assert_eq!(ui.workspace().session.stamp(), stamp);
        assert_eq!(manifest(ui), &before);
    }
}

#[test]
fn f1858_no_approval_blocks_both_operations_before_host_start() {
    let (mut ui, _) = rack_project(true, PluginId::Vst2(42), vec![]);
    bounce_tests::select_range(&mut ui, "Rack", 3., 1.);
    assert_blocked(&mut ui, "Approve active rack plug-ins");
}

fn approve(ui: &mut Harness, request: RackHostedRequest, binary: ApprovedBinary) {
    let session = &ui.app.workspace.as_ref().unwrap().session;
    ui.app
        .playback
        .set_rack_hosted(session, request, Some(binary))
        .unwrap();
}

#[test]
#[ignore = "requires self-built mode VST3 and capture VST2 instruments and sibling ndms-plugin-host"]
fn f1858_bounce_restores_nested_voice_and_cuts_latency_at_the_range_end() {
    // Nota runs plug-ins in its own process, so a print has only the latency that they report
    // (TrackFreezer.cs:107-124). The 64 frames that NDMS holds for its worker are left out.
    for (env, id, delay) in [
        (
            "NDMS_TEST_VST3_MODE_NOTE",
            "vst3:4e444d53544553544e4f544556335431",
            16,
        ),
        ("NDMS_TEST_CAPTURE_VOICE", "vst2:4e434150", 0),
    ] {
        let (id, binary) = fixture(env, id);
        let (mut ui, request) = rack_project(true, id, state(id, &binary, 0.25));
        bounce_tests::select_range(&mut ui, "Rack", 1., 2.);
        ui.app.playback.beat = 3.;
        let before = manifest(&ui).clone();
        approve(&mut ui, request, binary);
        bounce_tests::shortcut(&mut ui);
        finish(&mut ui);
        let after = manifest(&ui).clone();
        let clip = &after["tracks"][1]["audioClips"][0];
        assert_eq!(
            clip["startBeat"],
            3.,
            "{id}: {:?}",
            ui.app.notice.as_ref().map(|n| &n.message)
        );
        assert_eq!(clip["name"], "Rack");
        assert_eq!(after["transport"], before["transport"]);
        assert_eq!(after["tracks"][0], before["tracks"][0]);
        let pcm = bounce_tests::print_pcm(&ui).to_vec();
        assert_eq!(pcm.len(), 24000);
        for (frame, sample) in pcm.iter().enumerate() {
            let active = (13 + delay..69 + delay).contains(&frame) || frame >= 23760 + delay;
            assert_eq!(
                *sample,
                [if active { -0.25 } else { 0. }; 2],
                "{id} frame {frame}"
            );
        }
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("Printed.nota");
        ndms_storage::save_as(ui.workspace().session.document(), &path).unwrap();
        let saved = ProjectDocument::open(&path).unwrap();
        let sample = saved.manifest()["tracks"][1]["audioClips"][0]["sample"]
            .as_str()
            .unwrap();
        let audio = ndms_media::Audio::read(&saved.resolve_sample(sample).unwrap()).unwrap();
        assert_eq!(audio.frames, pcm);
        ui.app.dispatch(Action::Undo, &ui.ctx);
        assert_eq!(manifest(&ui), &before);
        ui.app.dispatch(Action::Redo, &ui.ctx);
        assert_eq!(manifest(&ui), &after);
        assert_eq!(bounce_tests::print_pcm(&ui), pcm);
    }
}

#[test]
#[ignore = "requires the self-built VST3 mode effect and sibling ndms-plugin-host"]
fn f1858_effect_in_an_instrument_slot_cannot_commit_a_silent_capture() {
    let (id, binary) = fixture(
        "NDMS_TEST_VST3_MODE",
        "vst3:4e444d53544553544741494e56335431",
    );
    let (mut ui, request) = rack_project(false, id, state(id, &binary, 0.25));
    bounce_tests::select_range(&mut ui, "Rack", 1., 2.);
    approve(&mut ui, request, binary);
    assert_blocked(&mut ui, "cannot be used as an instrument");
}

#[test]
#[ignore = "requires the self-built VST2 capture voice and sibling ndms-plugin-host"]
fn f1858_a_stalled_rack_voice_is_awaited_until_cancelled() {
    // Nota renders in place without a time limit (AudioExporter.cs:148).
    let (id, binary) = fixture("NDMS_TEST_CAPTURE_VOICE", "vst2:4e434150");
    let (mut ui, request) = rack_project(true, id, state(id, &binary, 0.875));
    bounce_tests::select_range(&mut ui, "Rack", 1., 2.);
    approve(&mut ui, request, binary);
    let stamp = ui.workspace().session.stamp();
    let before = manifest(&ui).clone();
    for action in [
        Action::TrackFreeze(
            stamp,
            crate::freeze::Edit::Freeze,
            vec![ui.workspace().session.track_id(0).unwrap()],
        ),
        Action::PasteBounced(stamp, None),
    ] {
        ui.app.dispatch(action, &ui.ctx);
        let limit = Instant::now() + Duration::from_secs(4);
        while Instant::now() < limit {
            ui.app.tick_freeze(&ui.ctx);
            assert!(ui.app.freeze.is_some());
            std::thread::sleep(Duration::from_millis(5));
        }
        ui.app.dispatch(Action::CancelFreeze, &ui.ctx);
        finish(&mut ui);
        let notice = ui.app.notice.as_ref().unwrap();
        assert!(!notice.error, "{}", notice.message);
        assert_eq!(ui.workspace().session.stamp(), stamp);
        assert_eq!(manifest(&ui), &before);
    }
}

#[test]
#[ignore = "requires the self-built VST3 mode instrument, effect and sibling ndms-plugin-host"]
fn f1858_pad_voice_and_effect_need_independent_approval_and_both_restore() {
    let (id, voice) = fixture(
        "NDMS_TEST_VST3_MODE_NOTE",
        "vst3:4e444d53544553544e4f544556335431",
    );
    let (plugin, gain) = fixture(
        "NDMS_TEST_VST3_MODE",
        "vst3:4e444d53544553544741494e56335431",
    );
    let effect = Child {
        plugin_id: plugin.to_string(),
        bypassed: true,
        payload: Payload::Bytes(state(plugin, &gain, 0.125)),
        ..Child::default()
    };
    let (mut ui, mut request) = rack_with_effects(true, id, state(id, &voice, 0.25), vec![effect]);
    let session = &mut ui.app.workspace.as_mut().unwrap().session;
    session
        .apply(
            session.stamp(),
            &[Command::EditNestedDrumRack {
                rack: request.rack,
                outer_chain: 0,
                edit: RackEdit::ActivateHostedChild {
                    chain: 0,
                    slot: Some(0),
                    plugin_id: plugin,
                },
            }],
        )
        .unwrap();
    request.stamp = session.stamp();
    ui.app.revision_changed(&ui.ctx);
    ready(&mut ui);
    bounce_tests::select_range(&mut ui, "Rack", 1., 2.);
    approve(&mut ui, request, voice);
    assert_blocked(&mut ui, "Approve active rack plug-ins");
    request.address.slot = Some(0);
    request.plugin = plugin;
    approve(&mut ui, request, gain);
    paste(&mut ui);
    let printed = bounce_tests::print_pcm(&ui);
    assert_eq!(printed.len(), 24000);
    for (index, frame) in printed.iter().enumerate() {
        // Both plug-ins report 16 frames, and the print keeps no worker block of either.
        let active = (45..101).contains(&index) || index >= 23792;
        assert_eq!(
            *frame,
            [if active { 0.03125 } else { 0. }; 2],
            "frame {index}"
        );
    }
}
