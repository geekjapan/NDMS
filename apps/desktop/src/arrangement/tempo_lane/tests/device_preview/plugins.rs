// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use ndms_engine::{LiveMidiEvent, LiveMidiKind, MidiWireEvent};
use ndms_plugins::{BinaryFormat, StagedBinary};
use ndms_session::PluginId;
use std::path::Path;

const NOTE: PluginId = PluginId::Vst3(*b"NDMSTESTNOTEV3T1");

fn hear_gain(player: &mut Player, ui: &Harness, dragging: bool, gain: f32) {
    // The centred track loses 3 dB per side.
    let level = gain * std::f32::consts::FRAC_1_SQRT_2;
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        assert_eq!(player.update(ui), dragging);
        let mut block = [[0.; 2]; 64];
        player.audio.process(&mut block);
        if block.iter().all(|[left, _]| (left - level).abs() < 1e-3) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "wanted {level}, heard {:?}",
            block[63]
        );
        // One callback period at this block size keeps the worker on time.
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
#[ignore = "requires the self-built VST3 instrument and sibling ndms-plugin-host"]
fn f1014_a_dragged_plugin_lane_is_heard_while_stopped_and_while_rolling() {
    let path = std::env::var_os("NDMS_TEST_VST3_INSTRUMENT").unwrap();
    let binary = StagedBinary::stage(BinaryFormat::Vst3, Path::new(&path))
        .unwrap()
        .approve();
    let mut document = ProjectDocument::new().manifest().clone();
    document["tracks"] = json!([{"name":"Keys","type":1,"volume":1.,
        "instrument":{"kind":-1,"pluginId":NOTE},
        "automation":[{"target":3,"deviceIndex":-1,"paramIndex":0,"pluginParamId":"0",
            "points":[{"beat":4.,"value":0.25}]}]}]);
    let mut ui = Harness::new(ProjectDocument::new().with_manifest(document).unwrap());
    let original = ui.session().document().manifest().clone();
    let session = &ui.app.workspace.as_ref().unwrap().session;
    let track = session.track_id(0).unwrap();
    ui.app
        .playback
        .approve_hosted(
            session,
            crate::devices_editor::HostedApproval {
                stamp: session.stamp(),
                track,
                device: session.device_id(track, DeviceKind::Instrument, 0).unwrap(),
                plugin_id: NOTE,
                binary: Some(binary),
            },
        )
        .unwrap();
    hosted::vst::connect_silent_output(&mut ui);
    ui.app.dispatch(Action::ToggleAutomationMode, &ui.ctx);
    ui.frame(vec![], Modifiers::NONE);
    let canvas = rect(
        &ui.frame(vec![], Modifiers::NONE),
        "Keys automation · Linear gain",
    );
    for rolling in [false, true] {
        let (renderer, _workers) = ui.app.playback.prepare_test_renderer(ui.session());
        let mut player = Player::with(ui.session(), 5., renderer);
        if !rolling {
            player.control.stop_at_beat(5.);
        }
        player.audio.process(&mut [[0.; 2]; 64]);
        let event = LiveMidiEvent::new(MidiWireEvent {
            frame_offset: 0,
            track: 0,
            role: 0,
            channel: 0,
            kind: LiveMidiKind::NoteOn {
                note_id: 1,
                pitch: 60,
                velocity: 1.,
            },
        });
        let stamp = player.control.snapshot().stamp;
        player.control.enqueue_live_midi(stamp, &[event]).unwrap();
        hear_gain(&mut player, &ui, false, 0.25);
        let (start, end) = (at(canvas, 4., 0.25), at(canvas, 4., 1.));
        press(&mut ui, start, Modifiers::NONE);
        ui.frame(vec![Event::PointerMoved(end)], Modifiers::NONE);
        hear_gain(&mut player, &ui, true, 1.);
        ui.frame(
            vec![key(egui::Key::Escape, Modifiers::NONE)],
            Modifiers::NONE,
        );
        hear_gain(&mut player, &ui, false, 0.25);
        release(&mut ui, end, Modifiers::NONE);
        assert_eq!(player.control.snapshot().playing, rolling);
        assert_eq!(ui.session().document().manifest(), &original);
        assert!(!ui.session().can_undo());
    }
}
