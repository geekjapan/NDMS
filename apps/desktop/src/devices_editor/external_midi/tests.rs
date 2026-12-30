// SPDX-License-Identifier: AGPL-3.0-only

use super::super::tests::{frame_at_height, test_context, text_position};
use super::*;
use ndms_project::ProjectDocument;
use serde_json::json;

struct CardTest {
    ctx: egui::Context,
    editor: DeviceEditor,
    session: ProjectSession,
    playback: Playback,
    ports: MidiInventory,
}

impl CardTest {
    fn new(tracks: Value) -> Self {
        let doc = ProjectDocument::new()
            .with_manifest(json!({"formatVersion":39,"tracks":tracks}))
            .unwrap();
        let mut test = Self {
            ctx: test_context(),
            editor: DeviceEditor::default(),
            session: ProjectSession::new(doc),
            playback: Playback::default(),
            ports: MidiInventory {
                backend: None,
                inputs: Vec::new(),
                outputs: [-8, 13]
                    .map(|id| MidiPortInfo {
                        id,
                        name: "Virtual".into(),
                    })
                    .into(),
                error: None,
            },
        };
        test.click("External MIDI");
        test
    }

    fn frame(&mut self, at: Option<egui::Pos2>) -> (Vec<egui::epaint::ClippedShape>, Vec<Command>) {
        self.editor
            .sync_midi_outputs(&self.session, &mut self.playback, Some(&self.ports), false);
        frame_at_height(
            &self.ctx,
            &mut self.editor,
            &self.session,
            self.session.track_id(0).unwrap(),
            at,
            1000.,
        )
    }

    #[track_caller]
    fn find(&mut self, label: &str) -> egui::Pos2 {
        self.frame(None);
        let (shapes, edits) = self.frame(None);
        assert!(edits.is_empty());
        text_position(&shapes, label)
    }

    fn click(&mut self, label: &str) {
        let at = self.find(label);
        let (_, edits) = self.frame(Some(at));
        if !edits.is_empty() {
            assert_eq!(edits.len(), 1);
            self.session
                .apply_manual(self.session.stamp(), &edits)
                .unwrap();
        }
    }

    fn settings(&self) -> &Value {
        &self.session.document().manifest()["tracks"][0]["instrument"]["externalMidi"]
    }
}

#[test]
fn card_picks_the_exact_port_and_requires_fresh_consent_on_reopen() {
    let mut test = CardTest::new(json!([{"type":1,"name":"First","instrument":{"kind":19},
        "midiClips":[{"startBeat":0,"lengthBeats":8,"notes":[{"pitch":60,"start":0,"length":7,"velocity":1.}]}]}]));
    test.click("Choose output");
    test.click("Virtual (-8)");
    test.find("Output disabled");
    test.click("Channel 1");
    test.click("Channel 16");
    assert_eq!(
        test.settings(),
        &json!({"outputUid":"-8","outputName":"Virtual","roleId":"","channel":16})
    );
    let assigned = test.session.stamp();
    let log = test.playback.capture_external_midi();
    test.click("Enable port for project");
    test.find("Waiting for audio route");
    assert_eq!(test.session.stamp(), assigned);
    test.playback
        .prepare_test_output(&test.ctx, &test.session, Some(0.))
        .unwrap();
    let tempo = test.session.playback_tempo().unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while log.lock().unwrap().is_empty() {
        test.playback.tick(
            &test.ctx,
            &mut test.session,
            &tempo,
            8.,
            Default::default(),
            |_| {},
        );
        assert!(
            std::time::Instant::now() < deadline,
            "{:?}",
            test.playback.error
        );
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert_eq!(*log.lock().unwrap(), [(-8, 0x209f_3c7f)]);
    test.find("Sending MIDI");
    test.click("Enable port for project");
    test.find("Output disabled");
    assert_eq!(*log.lock().unwrap(), [(-8, 0x209f_3c7f), (-8, 0x208f_3c00)]);
    test.playback.stop();
    test.click("Enable port for project");
    test.frame(None);
    let folder = tempfile::tempdir().unwrap();
    let bundle = folder.path().join("Route.nota");
    ndms_storage::save_as(test.session.document(), &bundle).unwrap();
    test.playback.replace_project();
    test.session = ProjectSession::new(ProjectDocument::open(&bundle).unwrap());
    test.editor.reset_project();
    test.click("External MIDI");
    test.find("Output disabled");
    test.find("Channel 16");
    test.ports.outputs.remove(0);
    test.find("Virtual · Not connected");
    test.find("Not connected");
    test.click("Virtual · Not connected");
    test.click("None");
    assert_eq!(test.settings()["outputUid"], "");
    assert_eq!(test.settings()["channel"], 16);
    test.session.undo(test.session.stamp()).unwrap();
    assert_eq!(test.settings()["outputUid"], "-8");
}

#[test]
fn role_manager_previews_followers_and_rebinds_once_while_stopped() {
    let mut test = CardTest::new(json!([
        {"type":1,"name":"First","instrument":{"kind":19}},
        {"type":1,"name":"Second","instrument":{"kind":19,"externalMidi":{"channel":4}}}
    ]));
    test.click("Choose output");
    test.click("Manage roles…");
    test.click("Add role");
    test.find("Role 1");
    test.click("Close");
    test.click("Choose output");
    test.click("Role 1");
    test.click("Channel 1");
    test.click("Keep channels (MPE)");
    let id = test.settings()["roleId"].as_str().unwrap().to_owned();
    let other = test.session.track_id(1).unwrap();
    test.session
        .apply_manual(
            test.session.stamp(),
            &[Command::SetExternalMidi {
                track: other,
                destination: Destination::Role { id: id.clone() },
            }],
        )
        .unwrap();
    let before = test.session.document().manifest().clone();
    test.click("Role 1");
    test.click("Manage roles…");
    test.find("Used by First, Second");
    test.click("Delete");
    test.click("Unbound");
    test.click("Virtual (13)");
    test.find("Move First, Second to Virtual (13)?");
    test.playback.playing = true;
    test.find("Stop playback and recording to rebind a role.");
    test.click("Rebind");
    assert_eq!(test.session.document().manifest(), &before);
    test.playback.playing = false;
    test.click("Rebind");
    test.click("Close");
    test.find("Virtual (13)");
    test.find("Output disabled");
    for (index, channel) in [0, 4].into_iter().enumerate() {
        let settings =
            &test.session.document().manifest()["tracks"][index]["instrument"]["externalMidi"];
        assert_eq!(settings["channel"], channel);
        assert_eq!(settings["roleId"], id);
        assert_eq!(settings["outputUid"], "13");
    }
    test.session.undo(test.session.stamp()).unwrap();
    assert_eq!(test.session.document().manifest(), &before);
    test.session.redo(test.session.stamp()).unwrap();
    test.click("Role 1");
    test.click("Virtual (-8)");
    assert_eq!(test.settings()["roleId"], "");
    assert_eq!(test.settings()["channel"], 0);
}

#[test]
fn unused_role_rename_and_delete_are_reversible_from_the_card() {
    use super::super::tests::frame_with_events_at_height;
    let mut test = CardTest::new(json!([{"type":1,"name":"First","instrument":{"kind":19}}]));
    test.click("Choose output");
    test.click("Manage roles…");
    test.click("Add role");
    let created = test.session.document().manifest().clone();
    test.click("Rename");
    test.click("Role 1");
    let (_, edits) = frame_with_events_at_height(
        &test.ctx,
        &mut test.editor,
        &test.session,
        test.session.track_id(0).unwrap(),
        vec![
            egui::Event::Key {
                key: egui::Key::A,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::COMMAND,
            },
            egui::Event::Text("Stage Synth".into()),
        ],
        1000.,
    );
    assert!(edits.is_empty());
    test.click("Save name");
    test.find("Stage Synth");
    let renamed = test.session.document().manifest().clone();
    assert_eq!(renamed["midiOutputRoles"][0]["name"], "Stage Synth");
    test.click("Delete");
    test.find("No project output roles");
    test.session.undo(test.session.stamp()).unwrap();
    assert_eq!(test.session.document().manifest(), &renamed);
    test.session.undo(test.session.stamp()).unwrap();
    assert_eq!(test.session.document().manifest(), &created);
    test.session.redo(test.session.stamp()).unwrap();
    assert_eq!(test.session.document().manifest(), &renamed);
}

#[test]
fn role_menus_skip_ambiguous_ids_in_imported_projects() {
    let roles = json!([{"id":"A"},{"id":"a"},{"id":"B"},{"id":""},{}]);
    let ids = unique_roles(array(&roles))
        .map(|(id, _)| id)
        .collect::<Vec<_>>();
    assert_eq!(ids, ["B"]);
}

#[test]
fn two_external_midi_cards_keep_their_own_statuses() {
    let mut test = CardTest::new(json!([
        {"type":1,"name":"First","instrument":{"kind":19,"externalMidi":{"outputUid":"-8","outputName":"Virtual","roleId":"","channel":1}}},
        {"type":1,"name":"Second","instrument":{"kind":19,"externalMidi":{"outputUid":"13","outputName":"Virtual","roleId":"","channel":1}}}
    ]));
    let _log = test.playback.capture_external_midi();
    test.playback
        .set_midi_output_enabled(&test.session, Some(&test.ports), -8, true);
    let first = test.session.track_id(0).unwrap();
    let second = test.session.track_id(1).unwrap();
    let first_device = test
        .session
        .device_id(first, DeviceKind::Instrument, 0)
        .unwrap();
    let second_device = test
        .session
        .device_id(second, DeviceKind::Instrument, 0)
        .unwrap();
    // Draw both tracks' cards between syncs, as happens when one is popped out and the other is docked.
    let generation = test.session.stamp().generation;
    let draw_both = |test: &mut CardTest| {
        test.editor
            .sync_midi_outputs(&test.session, &mut test.playback, Some(&test.ports), false);
        test.editor.track_selection(Some((generation, first)));
        test.editor.select_one(Some(first_device));
        let (shapes_first, _) = frame_at_height(
            &test.ctx,
            &mut test.editor,
            &test.session,
            first,
            None,
            1000.,
        );
        test.editor.track_selection(Some((generation, second)));
        test.editor.select_one(Some(second_device));
        let (shapes_second, _) = frame_at_height(
            &test.ctx,
            &mut test.editor,
            &test.session,
            second,
            None,
            1000.,
        );
        (shapes_first, shapes_second)
    };
    draw_both(&mut test);
    let (shapes_first, shapes_second) = draw_both(&mut test);
    text_position(&shapes_first, "Waiting for audio route");
    text_position(&shapes_second, "Output disabled");
}
