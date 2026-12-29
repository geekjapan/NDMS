// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{
    self, Context, Event, Modifiers, PointerButton, Pos2, RawInput, Rect, epaint::ClippedShape,
};
use ndms_project::ProjectDocument;
use ndms_session::{Command, DeviceKind, ProjectSession, TrackId};
use serde_json::json;

use super::{chain_cards, group_selection};
use crate::devices_editor::{
    Chain, DeviceEditor,
    tests::{find_text_position, test_context, text_position},
};

struct Inspector {
    ctx: Context,
    editor: DeviceEditor,
    events: Vec<egui::OutputCommand>,
}

impl Inspector {
    fn new() -> Self {
        Self {
            ctx: test_context(),
            editor: DeviceEditor::default(),
            events: Vec::new(),
        }
    }

    fn frame(
        &mut self,
        session: &ProjectSession,
        track: TrackId,
        click: Option<(Pos2, PointerButton, Modifiers)>,
    ) -> (Vec<ClippedShape>, Vec<Command>) {
        let mut input = RawInput::default();
        if let Some((pos, button, modifiers)) = click {
            input.modifiers = modifiers;
            input.events.push(Event::PointerMoved(pos));
            input
                .events
                .extend([true, false].map(|pressed| Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    modifiers,
                }));
        }
        self.raw(session, track, input)
    }

    fn raw(
        &mut self,
        session: &ProjectSession,
        track: TrackId,
        mut input: RawInput,
    ) -> (Vec<ClippedShape>, Vec<Command>) {
        input.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(960.0, 1200.0)));
        let mut commands = Vec::new();
        self.editor.refresh(session, Some(track));
        let output = self.ctx.run(input, |ctx| {
            egui::SidePanel::right("device-selection-test")
                .exact_width(248.0)
                .show(ctx, |ui| {
                    self.editor.show(ui, session, Some(track), &mut commands)
                });
        });
        self.events = output.platform_output.commands;
        (output.shapes, commands)
    }

    fn click(
        &mut self,
        session: &ProjectSession,
        track: TrackId,
        label: &str,
        button: PointerButton,
        modifiers: Modifiers,
    ) -> Vec<Command> {
        let (shapes, _) = self.frame(session, track, None);
        self.frame(
            session,
            track,
            Some((text_position(&shapes, label), button, modifiers)),
        )
        .1
    }
}

fn fixture() -> ProjectSession {
    ProjectSession::new(ProjectDocument::new().with_manifest(json!({
        "formatVersion": 39,
        "tracks": [
            {"name": "Example", "type": 1, "midiEffects": [{"kind": 4}], "instrument": {"kind": 0},
             "devices": [{"builtinKind": 4}, {"builtinKind": 16}]},
            {"name": "Other track", "type": 0, "devices": [{"builtinKind": 4}, {"builtinKind": 16}]}
        ]
    })).unwrap())
}

#[test]
fn f2021_device_header_requests_its_page_without_project_data() {
    let session = ProjectSession::new(ProjectDocument::new().with_manifest(json!({
        "formatVersion": 39,
        "tracks": [{
            "name": "Synthetic track",
            "type": 1,
            "midiEffects": [{"kind": 4}],
            "instrument": {"kind": 0},
            "devices": [
                {"builtinKind": 16},
                {"builtinKind": -1, "pluginId": "https://invalid.example/hidden", "pluginName": "Synthetic plug-in", "bypassed": true},
            ],
        }]
    })).unwrap());
    let track = session.track_id(0).unwrap();

    for (device, url) in [
        (
            "Velocity",
            "https://nota-daw.github.io/nota-docs/devices/midi-effects/velocity/",
        ),
        (
            "Synth",
            "https://nota-daw.github.io/nota-docs/devices/instruments/synth/",
        ),
        (
            "EQ Three",
            "https://nota-daw.github.io/nota-docs/devices/audio-effects/eq-3/",
        ),
        (
            "Synthetic plug-in",
            "https://nota-daw.github.io/nota-docs/plugins/",
        ),
    ] {
        let mut ui = Inspector::new();
        assert!(
            ui.click(
                &session,
                track,
                device,
                PointerButton::Secondary,
                Modifiers::NONE
            )
            .is_empty()
        );
        assert!(ui.events.is_empty());
        assert!(
            ui.click(
                &session,
                track,
                "Documentation",
                PointerButton::Primary,
                Modifiers::NONE
            )
            .is_empty()
        );
        assert_eq!(
            ui.events,
            [egui::OutputCommand::OpenUrl(egui::OpenUrl::same_tab(url))]
        );
        ui.frame(&session, track, None);
        assert!(ui.events.is_empty());
    }
}

#[test]
fn cross_section_range_toggle_and_one_undo_for_bypass() {
    let mut session = fixture();
    let track = session.track_id(0).unwrap();
    let before = session.document().manifest().clone();
    let mut ui = Inspector::new();

    assert!(
        ui.click(
            &session,
            track,
            "Velocity",
            PointerButton::Primary,
            Modifiers::NONE
        )
        .is_empty()
    );
    assert!(
        ui.click(
            &session,
            track,
            "Utility",
            PointerButton::Primary,
            Modifiers::SHIFT
        )
        .is_empty()
    );
    assert!(
        ui.click(
            &session,
            track,
            "Synth",
            PointerButton::Primary,
            Modifiers::COMMAND
        )
        .is_empty()
    );
    assert!(
        ui.click(
            &session,
            track,
            "Velocity",
            PointerButton::Secondary,
            Modifiers::NONE
        )
        .is_empty()
    );

    let (shapes, _) = ui.frame(&session, track, None);
    text_position(&shapes, "2 devices selected");
    let commands = ui.click(
        &session,
        track,
        "Bypass selected",
        PointerButton::Primary,
        Modifiers::NONE,
    );
    session.apply_manual(session.stamp(), &commands).unwrap();
    let row = &session.document().manifest()["tracks"][0];
    assert_eq!(row["midiEffects"][0]["bypassed"], true);
    assert_eq!(row["devices"][0]["bypassed"], true);
    assert_eq!(
        row["instrument"]["bypassed"],
        before["tracks"][0]["instrument"]["bypassed"]
    );
    assert_eq!(
        row["devices"][1]["bypassed"],
        before["tracks"][0]["devices"][1]["bypassed"]
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);

    // A second command's stale ID must leave the first command unapplied.
    let stale = session
        .device_id(session.track_id(1).unwrap(), DeviceKind::Audio, 0)
        .unwrap();
    session
        .apply_manual(session.stamp(), &[Command::RemoveDevice { device: stale }])
        .unwrap();
    let stamp = session.stamp();
    let before = session.document().manifest().clone();
    let mut invalid = commands;
    invalid.push(Command::SetDeviceBypass {
        device: stale,
        bypassed: true,
    });
    assert!(session.apply_manual(stamp, &invalid).is_err());
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &before);
}

#[test]
fn folded_device_keeps_name_bypass_and_state_across_reorder_save_and_undo() {
    let mut session = fixture();
    let track = session.track_id(1).unwrap();
    let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    let mut ui = Inspector::new();
    ui.click(
        &session,
        track,
        "Utility",
        PointerButton::Primary,
        Modifiers::NONE,
    );
    let (shapes, _) = ui.frame(&session, track, None);
    text_position(&shapes, "Move down");

    let commands = ui.click(
        &session,
        track,
        "Utility",
        PointerButton::Primary,
        Modifiers::NONE,
    );
    assert!(
        matches!(commands.as_slice(), [Command::SetDeviceFolded { device: target, folded: true }] if *target == device)
    );
    session.apply_manual(session.stamp(), &commands).unwrap();
    let (shapes, _) = ui.frame(&session, track, None);
    text_position(&shapes, "Utility");
    assert!(find_text_position(&shapes, "Move down").is_none());

    let bypass = ui.click(
        &session,
        track,
        "Bypass",
        PointerButton::Primary,
        Modifiers::NONE,
    );
    assert!(
        matches!(bypass.as_slice(), [Command::SetDeviceBypass { device: target, bypassed: true }] if *target == device)
    );
    session.apply_manual(session.stamp(), &bypass).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][1]["devices"][0]["bypassed"],
        true
    );
    session.undo(session.stamp()).unwrap();

    ui.click(
        &session,
        track,
        "Utility",
        PointerButton::Secondary,
        Modifiers::NONE,
    );
    let commands = ui.click(
        &session,
        track,
        "Move down",
        PointerButton::Primary,
        Modifiers::NONE,
    );
    session.apply_manual(session.stamp(), &commands).unwrap();
    assert_eq!(session.device_id(track, DeviceKind::Audio, 1), Some(device));
    assert_eq!(
        session.document().manifest()["tracks"][1]["devices"][1]["folded"],
        true
    );

    let scratch = tempfile::tempdir().unwrap();
    let save = scratch.path().join("folded.nota");
    ndms_storage::save_as(session.document(), &save).unwrap();
    let reopened = ProjectDocument::open(&save).unwrap();
    assert_eq!(
        reopened.manifest()["tracks"][1]["devices"][1]["folded"],
        true
    );

    session.undo(session.stamp()).unwrap();
    assert_eq!(session.device_id(track, DeviceKind::Audio, 0), Some(device));
    assert_eq!(
        session.document().manifest()["tracks"][1]["devices"][0]["folded"],
        true
    );
    session.undo(session.stamp()).unwrap();
    assert_ne!(
        session.document().manifest()["tracks"][1]["devices"][0]["folded"],
        true
    );
    session.redo(session.stamp()).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][1]["devices"][0]["folded"],
        true
    );
}

#[test]
fn dragging_selected_effects_keeps_their_order_and_groups_the_same_devices() {
    let mut session = ProjectSession::new(ProjectDocument::new().with_manifest(json!({
        "formatVersion": 39,
        "tracks": [{"name": "Effects", "type": 0,
                    "devices": [{"builtinKind": 4}, {"builtinKind": 1}, {"builtinKind": 3}, {"builtinKind": 2}]}]
    })).unwrap());
    let track = session.track_id(0).unwrap();
    let before = session.document().manifest().clone();
    let order = |session: &ProjectSession| {
        (0..4)
            .map(|index| session.device_id(track, DeviceKind::Audio, index).unwrap())
            .collect::<Vec<_>>()
    };
    let ids = order(&session);
    let mut ui = Inspector::new();
    ui.click(
        &session,
        track,
        "Utility",
        PointerButton::Primary,
        Modifiers::NONE,
    );
    ui.click(
        &session,
        track,
        "Compressor",
        PointerButton::Primary,
        Modifiers::SHIFT,
    );
    let (shapes, _) = ui.frame(&session, track, None);
    let source = text_position(&shapes, "Utility");
    let below_delay = text_position(&shapes, "Delay") + egui::vec2(0.0, 5.0);
    let pointer = |pos, pressed| Event::PointerButton {
        pos,
        pressed,
        button: PointerButton::Primary,
        modifiers: Modifiers::NONE,
    };
    for events in [
        vec![Event::PointerMoved(source), pointer(source, true)],
        vec![Event::PointerMoved(below_delay)],
    ] {
        let (_, commands) = ui.raw(
            &session,
            track,
            RawInput {
                events,
                ..Default::default()
            },
        );
        assert!(commands.is_empty());
    }
    let (_, commands) = ui.raw(
        &session,
        track,
        RawInput {
            events: vec![pointer(below_delay, false)],
            ..Default::default()
        },
    );
    session.apply_manual(session.stamp(), &commands).unwrap();
    assert_eq!(order(&session), [ids[2], ids[0], ids[1], ids[3]]);

    ui.click(
        &session,
        track,
        "Utility",
        PointerButton::Secondary,
        Modifiers::NONE,
    );
    let (shapes, _) = ui.frame(&session, track, None);
    text_position(&shapes, "2 devices selected");
    let commands = ui.click(
        &session,
        track,
        "Group into rack",
        PointerButton::Primary,
        Modifiers::NONE,
    );
    session.apply_manual(session.stamp(), &commands).unwrap();
    let (shapes, _) = ui.frame(&session, track, None);
    text_position(&shapes, "Put 2 devices in an Audio Effect Rack.");
    let chain = &session.document().manifest()["tracks"][0]["devices"];
    assert_eq!(chain.as_array().unwrap().len(), 3);
    assert_eq!(chain[1]["builtinKind"], 5);
    assert_eq!(session.device_id(track, DeviceKind::Audio, 0), Some(ids[2]));
    assert_eq!(session.device_id(track, DeviceKind::Audio, 2), Some(ids[3]));

    session.undo(session.stamp()).unwrap();
    assert_eq!(order(&session), [ids[2], ids[0], ids[1], ids[3]]);
    session.undo(session.stamp()).unwrap();
    assert_eq!(order(&session), ids);
    assert_eq!(session.document().manifest(), &before);
}

#[test]
fn selected_effects_move_to_another_track_in_chain_order_and_undo_together() {
    let mut session = ProjectSession::new(ProjectDocument::new().with_manifest(json!({
        "formatVersion": 39,
        "tracks": [
            {"name": "Source", "type": 0, "devices": [{"builtinKind": 4}, {"builtinKind": 3}]},
            {"name": "Destination", "type": 0, "devices": [{"builtinKind": 1}]}
        ]
    })).unwrap());
    let source = session.track_id(0).unwrap();
    let destination = session.track_id(1).unwrap();
    let ids =
        [source, destination].map(|track| session.device_id(track, DeviceKind::Audio, 0).unwrap());
    let last = session.device_id(source, DeviceKind::Audio, 1).unwrap();
    let before = session.document().manifest().clone();
    let mut ui = Inspector::new();
    ui.click(
        &session,
        source,
        "Delay",
        PointerButton::Primary,
        Modifiers::NONE,
    );
    ui.click(
        &session,
        source,
        "Utility",
        PointerButton::Primary,
        Modifiers::SHIFT,
    );
    ui.click(
        &session,
        source,
        "Utility",
        PointerButton::Secondary,
        Modifiers::NONE,
    );
    let (shapes, _) = ui.frame(&session, source, None);
    text_position(&shapes, "2 devices selected");
    ui.click(
        &session,
        source,
        "Move to track",
        PointerButton::Primary,
        Modifiers::NONE,
    );
    let commands = ui.click(
        &session,
        source,
        "Destination",
        PointerButton::Primary,
        Modifiers::NONE,
    );
    session.apply_manual(session.stamp(), &commands).unwrap();
    assert_eq!(session.device_id(source, DeviceKind::Audio, 0), None);
    assert_eq!(
        [0, 1, 2].map(|index| session.device_id(destination, DeviceKind::Audio, index)),
        [Some(ids[1]), Some(ids[0]), Some(last)]
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
}
#[test]
fn mixer_reveal_follows_the_new_chain_and_tracks_instrument_bypass() {
    let mut session = fixture();
    let a = session.track_id(0).unwrap();
    let b = session.track_id(1).unwrap();
    let instrument = session.device_id(a, DeviceKind::Instrument, 0).unwrap();
    let effect = session.device_id(b, DeviceKind::Audio, 0).unwrap();
    let mut ui = Inspector::new();
    ui.frame(&session, a, None);
    assert!(
        ui.editor
            .reveal_from_mixer(&session, b, Some(effect), false)
    );
    let (shapes, _) = ui.frame(&session, b, None);
    assert!(ui.editor.is_selected(effect));
    text_position(&shapes, "Move down");
    let bypassed = |session: &ProjectSession| {
        crate::devices_editor::chain_rows(
            session,
            a,
            &session.document().manifest()["tracks"][0],
            DeviceKind::Instrument,
        )
        .next()
        .unwrap()
        .2
    };
    assert!(!bypassed(&session));
    session
        .apply(
            session.stamp(),
            &[Command::SetDeviceBypass {
                device: instrument,
                bypassed: true,
            }],
        )
        .unwrap();
    assert!(bypassed(&session));
    session.undo(session.stamp()).unwrap();
    assert!(!bypassed(&session));
}

#[test]
fn folding_a_default_instrument_preserves_its_replaceability() {
    let mut session = fixture();
    let a = session.track_id(0).unwrap();
    let instrument = session.device_id(a, DeviceKind::Instrument, 0).unwrap();
    for folded in [true, false] {
        session
            .apply(
                session.stamp(),
                &[Command::SetDeviceFolded {
                    device: instrument,
                    folded,
                }],
            )
            .unwrap();
        assert!(crate::devices_editor::pristine_instrument(
            &session.document().manifest()["tracks"][0]["instrument"]
        ));
    }
    assert!(!crate::devices_editor::pristine_instrument(
        &json!({"kind":0,"folded":false,"state":"unchanged"})
    ));
    assert!(!crate::devices_editor::pristine_instrument(
        &json!({"kind":0,"folded":"invalid"})
    ));
    session
        .apply(
            session.stamp(),
            &[Command::InsertDevice {
                track: a,
                kind: DeviceKind::Instrument,
                builtin_kind: 1,
                index: 0,
            }],
        )
        .unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["instrument"]["kind"],
        1
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(
        session.device_id(a, DeviceKind::Instrument, 0),
        Some(instrument)
    );
}

// Nota clears a key that would listen to its own track and says so (EngineDeviceTransfer.cpp
// 126-137, MainWindow.DeviceMoves.cs 134). It does not refuse the move.
#[test]
fn a_move_onto_the_key_source_reports_a_direct_or_nested_sidechain() {
    let mut session = ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39, "tracks":[
                    {"type":0, "devices":[{"builtinKind":1,"sidechainSource":1,"folded":true}]},
                    {"type":0, "name":"Detector"}, {"type":0,"name":"Safe"}]
            }))
            .unwrap(),
    );
    let track = session.track_id(0).unwrap();
    let mut ui = Inspector::new();
    for (name, button) in [
        ("Compressor", PointerButton::Secondary),
        ("Move to track", PointerButton::Primary),
    ] {
        assert!(
            ui.click(&session, track, name, button, Modifiers::NONE)
                .is_empty()
        );
    }
    let commands = ui.click(
        &session,
        track,
        "Detector",
        PointerButton::Primary,
        Modifiers::NONE,
    );
    session.apply(session.stamp(), &commands).unwrap();
    let sidechains = |session: &ProjectSession| {
        let result = session.last_device_transfer().unwrap();
        result.device.sidechains
    };
    assert_eq!(sidechains(&session), 1);

    let nested = json!([
        {"host":1,"source":2},{"host":-1000,"source":1},{"host":0,"source":-1}
    ]);
    let mut session = ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39, "tracks":[
                    {"type":1, "devices":[{"builtinKind":5},{"builtinKind":5}],
                     "midiEffects":[{"kind":6}], "nestedSidechains":nested},
                    {"type":1}, {"type":1}]
            }))
            .unwrap(),
    );
    let track = session.track_id(0).unwrap();
    for (kind, slot, target, expected) in [
        (DeviceKind::Audio, 1, 2, 1),
        (DeviceKind::Midi, 0, 1, 1),
        (DeviceKind::Audio, 0, 1, 0),
        (DeviceKind::Midi, 0, 2, 0),
    ] {
        let command = Command::TransferDeviceCard {
            device: session.device_id(track, kind, slot).unwrap(),
            track: session.track_id(target).unwrap(),
            index: 0,
            copy: false,
        };
        session.apply(session.stamp(), &[command]).unwrap();
        assert_eq!(
            sidechains(&session),
            expected,
            "{kind:?} {slot} to {target}"
        );
        session.undo(session.stamp()).unwrap();
    }
}

#[test]
fn f0463_cross_section_clipboard_replaces_instrument_and_remaps_destination_controls() {
    let mut session = ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,
                "tracks":[
                    {"name":"Source","type":1,
                     "midiEffects":[{"kind":0,"params":[1.0],"ccDestDevice":0,"ccDestParam":0}],
                     "instrument":{"kind":0,"bypassed":true,"folded":true,"preset":"Synthetic"},
                     "devices":[{"builtinKind":4,"params":[0.4]}]},
                    {"name":"Destination","type":1,
                     "instrument":{"kind":2},
                     "midiEffects":[{"kind":4},{"kind":0,"ccDestDevice":1,"ccDestParam":0}],
                     "devices":[{"builtinKind":16},{"builtinKind":3}],
                     "automation":[{"target":2,"deviceIndex":1,"paramIndex":0,"points":[{"beat":0.0,"value":0.25}]}],
                     "modulators":[{"id":1,"kind":0}],
                     "cvLinks":[{"source":1,"device":1,"param":0,"targetKind":0}],
                     "midiClips":[{"startBeat":0.0,"lengthBeats":4.0,"notes":[{"pitch":60,"start":0.0,"length":0.5}]}]},
                    {"name":"Audio only","type":0}
                ]
            }))
            .unwrap(),
    );
    let source = session.track_id(0).unwrap();
    let destination = session.track_id(1).unwrap();
    let audio = session.track_id(2).unwrap();
    let before = session.document().manifest().clone();
    let old_instrument = session
        .device_id(destination, DeviceKind::Instrument, 0)
        .unwrap();
    let old_delay = session
        .device_id(destination, DeviceKind::Audio, 1)
        .unwrap();
    let old_arp = session.device_id(destination, DeviceKind::Midi, 1).unwrap();
    let mut ui = Inspector::new();

    for (label, button, modifiers) in [
        ("Arpeggiator", PointerButton::Primary, Modifiers::NONE),
        ("Utility", PointerButton::Primary, Modifiers::SHIFT),
        ("Utility", PointerButton::Secondary, Modifiers::NONE),
        ("Copy", PointerButton::Primary, Modifiers::NONE),
    ] {
        assert!(
            ui.click(&session, source, label, button, modifiers)
                .is_empty()
        );
    }
    assert!(!session.can_undo());

    assert!(
        ui.click(
            &session,
            audio,
            "Audio Effects",
            PointerButton::Primary,
            Modifiers::NONE
        )
        .is_empty()
    );
    let paste = || RawInput {
        events: vec![Event::Paste(String::new())],
        ..RawInput::default()
    };
    let (_, commands) = ui.raw(&session, audio, paste());
    session.apply(session.stamp(), &commands).unwrap();
    let audio_row = &session.document().manifest()["tracks"][2];
    assert_eq!(audio_row["devices"][0]["params"], json!([0.4]));
    assert!(audio_row["instrument"].is_null());
    assert!(audio_row["midiEffects"].is_null());
    session.undo(session.stamp()).unwrap();

    for (label, modifiers) in [
        ("Velocity", Modifiers::NONE),
        ("EQ Three", Modifiers::COMMAND),
    ] {
        assert!(
            ui.click(
                &session,
                destination,
                label,
                PointerButton::Primary,
                modifiers
            )
            .is_empty()
        );
    }
    let (_, commands) = ui.raw(&session, destination, paste());
    session.apply(session.stamp(), &commands).unwrap();
    let manifest = session.document().manifest();
    let row = &manifest["tracks"][1];
    assert_eq!(manifest["tracks"][0], before["tracks"][0]);
    assert_eq!(row["midiClips"], before["tracks"][1]["midiClips"]);
    assert_eq!(row["instrument"], before["tracks"][0]["instrument"]);
    assert_eq!(row["midiEffects"][1]["params"][0], 1.0);
    assert!(row["midiEffects"][1]["ccDestDevice"].is_null());
    assert_eq!(row["midiEffects"][2]["ccDestDevice"], 2);
    assert_eq!(row["devices"][1]["params"], json!([0.4]));
    assert_eq!(row["automation"][0]["deviceIndex"], 2);
    assert_eq!(row["cvLinks"][0]["device"], 2);
    assert_ne!(
        session.device_id(destination, DeviceKind::Instrument, 0),
        Some(old_instrument)
    );
    assert_eq!(
        session.device_id(destination, DeviceKind::Audio, 2),
        Some(old_delay)
    );
    assert_eq!(
        session.device_id(destination, DeviceKind::Midi, 2),
        Some(old_arp)
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert_eq!(
        session.device_id(destination, DeviceKind::Instrument, 0),
        Some(old_instrument)
    );
    assert!(!session.can_undo());
}

fn mixed_transfer_fixture() -> ProjectDocument {
    let base = ProjectDocument::new();
    let mut manifest = base.manifest().clone();
    manifest["tracks"] = json!([
        {"name":"Source","type":1,"instrument":{"kind":1,"bypassed":true,"preset":"Sampler state"},
         "midiEffects":[{"kind":4,"params":[0.5]}],
         "devices":[{"builtinKind":1,"sidechainSource":2,"sidechainTapPre":true}, {"builtinKind":4,"params":[0.4]}, {"builtinKind":16}],
         "automation":[
             {"target":4,"deviceIndex":0,"paramIndex":0,"points":[{"beat":0,"value":0.3}]},
             {"target":3,"deviceIndex":-1,"paramIndex":0,"points":[{"beat":1,"value":0.5}]},
             {"target":2,"deviceIndex":1,"paramIndex":0,"points":[{"beat":2,"value":0.7}]}
         ],
         "midiClips":[{"startBeat":0.0,"lengthBeats":4.0,"notes":[]}],
         "sessionSlots":[{"scene":0,"lengthBeats":4.0,"notes":[]}]},
        {"name":"Destination","type":1,"instrument":{"kind":11,"sidechainSource":0},
         "midiEffects":[{"kind":1}],"devices":[{"builtinKind":3}],
         "automation":[{"target":2,"deviceIndex":0,"paramIndex":1,"points":[{"beat":0,"value":0.2}]}],
         "cvLinks":[{"source":1,"device":0,"targetKind":0,"param":1}],
         "modulators":[{"id":1,"kind":0}]},
        {"name":"Key","type":1,"instrument":{"kind":0}},
        {"name":"Audio only","type":0,
         "devices":[{"builtinKind":1,"sidechainSource":6,"sidechainPart":0}]},
        {"name":"Hosted","type":1,"instrument":{"kind":-1,"pluginId":"Synthetic absent plugin"}},
        {"name":"Conflict","type":1,"instrument":{"kind":0},
         "automation":[{"target":3,"deviceIndex":-1,"chain":0,"paramIndex":0,"points":[]}]},
        {"name":"Part source","type":1,"instrument":{"kind":19}}
    ]);
    base.with_manifest(manifest).unwrap()
}

fn open_mixed_transfer(ui: &mut Inspector, session: &ProjectSession, source: TrackId) {
    for (label, button, modifiers) in [
        ("Velocity", PointerButton::Primary, Modifiers::NONE),
        ("Utility", PointerButton::Primary, Modifiers::SHIFT),
        ("Utility", PointerButton::Secondary, Modifiers::NONE),
        ("Move to track", PointerButton::Primary, Modifiers::NONE),
    ] {
        assert!(
            ui.click(session, source, label, button, modifiers)
                .is_empty()
        );
    }
}

#[test]
fn f0463_mixed_track_move_confirms_and_preserves_order_state_automation_and_sidechain() {
    use ndms_session::{LaunchMapping, LaunchSource, RackEdit};

    use crate::{Action, Desktop, Workspace};

    let mut ui = Inspector::new();
    let mut app = Desktop::empty(None, vec![]);

    let mut project = ProjectSession::new(mixed_transfer_fixture());
    let source = project.track_id(0).unwrap();
    project
        .apply(
            project.stamp(),
            &[Command::ReplaceBuiltinInstrument {
                track: source,
                kind: 3,
            }],
        )
        .unwrap();
    let rack = project
        .device_id(source, DeviceKind::Instrument, 0)
        .unwrap();
    let mapping = LaunchMapping::new(LaunchSource::Cc {
        channel: 1,
        number: 22,
    });
    project
        .apply(
            project.stamp(),
            &[
                Command::EditRack {
                    rack,
                    edit: RackEdit::AddChain {
                        instrument_kind: Some(0),
                    },
                },
                Command::EditRack {
                    rack,
                    edit: RackEdit::SetChainMidiMapping {
                        chain: 0,
                        solo: false,
                        mapping: Some(mapping),
                    },
                },
            ],
        )
        .unwrap();
    app.workspace = Some(Workspace::new(project.document().clone(), &ui.ctx, false));
    let session = &app.workspace.as_ref().unwrap().session;
    let source = session.track_id(0).unwrap();
    let destination = session.track_id(1).unwrap();
    let key = session.track_id(2).unwrap();
    let moved = [
        (DeviceKind::Midi, 0, 1),
        (DeviceKind::Audio, 0, 1),
        (DeviceKind::Audio, 1, 2),
        (DeviceKind::Instrument, 0, 0),
    ]
    .map(|(stage, old, new)| (stage, new, session.device_id(source, stage, old).unwrap()));
    let before = session.document().manifest().clone();
    let before_midi = session.document().midi_map_rows().to_vec();
    let stamp = session.stamp();

    open_mixed_transfer(&mut ui, session, source);
    let (shapes, _) = ui.frame(session, source, None);
    text_position(&shapes, "Move 4 devices to track");
    assert!(find_text_position(&shapes, "4 · Audio only").is_none());

    for label in ["2 · Destination", "Cancel"] {
        assert!(
            ui.click(
                session,
                source,
                label,
                PointerButton::Primary,
                Modifiers::NONE
            )
            .is_empty()
        );
    }
    assert_eq!(session.stamp(), stamp);
    assert!(!session.can_undo());

    open_mixed_transfer(&mut ui, session, source);
    assert!(
        ui.click(
            session,
            source,
            "2 · Destination",
            PointerButton::Primary,
            Modifiers::NONE
        )
        .is_empty()
    );
    let commands = ui.click(
        session,
        source,
        "Confirm move",
        PointerButton::Primary,
        Modifiers::NONE,
    );
    app.dispatch(Action::PanelCommands(stamp, commands), &ui.ctx);

    let workspace = app.workspace.as_ref().unwrap();
    let session = &workspace.session;
    assert_eq!(workspace.selected_track(), Some(destination));
    assert_eq!(session.track_index(source), None);
    assert_eq!(session.track_index(key), Some(1));
    for (stage, index, id) in moved {
        assert_eq!(session.device_id(destination, stage, index), Some(id));
    }
    let after = session.document().manifest().clone();
    let after_midi = session.document().midi_map_rows().to_vec();
    let rack = session
        .device_id(destination, DeviceKind::Instrument, 0)
        .unwrap();
    assert_eq!(
        session.rack_midi_mappings().collect::<Vec<_>>(),
        [(destination, rack, 0, false, mapping)]
    );
    let row = &after["tracks"][0];
    assert_eq!(row["instrument"], before["tracks"][0]["instrument"]);
    assert_eq!(row["midiEffects"][1], before["tracks"][0]["midiEffects"][0]);
    assert_eq!(
        row["devices"],
        json!([
            {"builtinKind":3},
            {"builtinKind":1,"sidechainSource":1,"sidechainTapPre":true},
            {"builtinKind":4,"params":[0.4]}
        ])
    );
    assert_eq!(
        row["automation"],
        json!([
            {"target":2,"deviceIndex":0,"paramIndex":1,"points":[{"beat":0,"value":0.2}]},
            {"target":4,"deviceIndex":1,"paramIndex":0,"points":[{"beat":0,"value":0.3}]},
            {"target":2,"deviceIndex":2,"paramIndex":0,"points":[{"beat":2,"value":0.7}]},
            {"target":3,"deviceIndex":-1,"paramIndex":0,"points":[{"beat":1,"value":0.5}]}
        ])
    );
    assert_eq!(row["cvLinks"], before["tracks"][1]["cvLinks"]);
    assert!(row["midiClips"].is_null());
    assert!(row["sessionSlots"].is_null());

    let scratch = tempfile::tempdir().unwrap();
    let save = scratch.path().join("moved-devices.nota");
    ndms_storage::save_as(session.document(), &save).unwrap();
    let reopened = ProjectDocument::open(&save).unwrap();
    assert_eq!(reopened.midi_map_rows(), after_midi);
    let reopened_session = ProjectSession::new(reopened.clone());
    let reopened_rack = reopened_session
        .device_id(
            reopened_session.track_id(0).unwrap(),
            DeviceKind::Instrument,
            0,
        )
        .unwrap();
    assert_eq!(
        reopened_session
            .rack_state(reopened_rack)
            .unwrap()
            .chains
            .len(),
        1
    );
    for field in [
        "instrument",
        "midiEffects",
        "devices",
        "automation",
        "cvLinks",
    ] {
        assert_eq!(reopened.manifest()["tracks"][0][field], row[field]);
    }

    app.dispatch(Action::Undo, &ui.ctx);
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(session.document().manifest(), &before);
    assert_eq!(session.document().midi_map_rows(), before_midi);
    assert!(!session.can_undo());
    app.dispatch(Action::Redo, &ui.ctx);
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(session.document().manifest(), &after);
    assert_eq!(session.document().midi_map_rows(), after_midi);
    for (stage, index, id) in moved {
        assert_eq!(session.device_id(destination, stage, index), Some(id));
    }
}

#[test]
fn f0463_mixed_track_move_blocks_hosted_and_stale_destinations() {
    let mut session = ProjectSession::new(mixed_transfer_fixture());
    let source = session.track_id(0).unwrap();
    let destination = session.track_id(1).unwrap();
    let stamp = session.stamp();
    let before = session.document().manifest().clone();
    let mut ui = Inspector::new();
    open_mixed_transfer(&mut ui, &session, source);

    for label in ["5 · Hosted", "Confirm move"] {
        assert!(
            ui.click(
                &session,
                source,
                label,
                PointerButton::Primary,
                Modifiers::NONE
            )
            .is_empty()
        );
    }
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());

    assert!(
        ui.click(
            &session,
            source,
            "2 · Destination",
            PointerButton::Primary,
            Modifiers::NONE
        )
        .is_empty()
    );
    let (shapes, _) = ui.frame(&session, source, None);
    let confirm = text_position(&shapes, "Confirm move");
    session
        .apply(stamp, &[Command::DeleteTrack { track: destination }])
        .unwrap();
    let (shapes, commands) = ui.frame(
        &session,
        source,
        Some((confirm, PointerButton::Primary, Modifiers::NONE)),
    );
    assert!(commands.is_empty());
    assert!(find_text_position(&shapes, "Confirm move").is_none());
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
}

/// Move the mixed selection through the menu, as the desktop does.
fn move_mixed_transfer(
    ui: &mut Inspector,
    app: &mut crate::Desktop,
    source: TrackId,
    destination: &str,
) {
    let session = &app.workspace.as_ref().unwrap().session;
    let stamp = session.stamp();
    open_mixed_transfer(ui, session, source);
    let mut commands = Vec::new();
    for label in [destination, "Confirm move"] {
        assert!(commands.is_empty());
        commands = ui.click(
            session,
            source,
            label,
            PointerButton::Primary,
            Modifiers::NONE,
        );
    }
    assert_eq!(commands.len(), 4);
    std::mem::swap(&mut ui.editor, &mut app.device_editor);
    app.dispatch(crate::Action::PanelCommands(stamp, commands), &ui.ctx);
}

// Nota moves the devices, reports the cut links in the status line and takes all of it back in
// one undo (EngineDeviceTransfer.cpp 100-137 and 228-247, MainWindow.DeviceMoves.cs 65-102,
// 134-136).
#[test]
fn f0463_mixed_track_move_reports_every_disconnected_listener_and_undoes_once() {
    let base = mixed_transfer_fixture();
    let devices = json!([{"builtinKind":1,"sidechainSource":0}]);
    for (track, field, listener, target, cut) in [
        (1, "devices", devices, "2 · Destination", "1 sidechain"),
        (
            5,
            "instrument",
            json!({"kind":11,"sidechainSource":0}),
            "2 · Destination",
            "1 sidechain",
        ),
        (
            3,
            "recordInput",
            json!(2),
            "2 · Destination",
            "1 track route",
        ),
        (2, "midiFrom", json!(0), "2 · Destination", "1 track route"),
        (
            2,
            "midiFromTracks",
            json!([0]),
            "2 · Destination",
            "1 track route",
        ),
        (
            3,
            "mainOutput",
            json!(0),
            "2 · Destination",
            "1 track route",
        ),
        // Destination stays in these moves, and its Flux loses the source as well. The
        // moved Compressor listens to Key, and an insert on Audio only to a part of the last.
        (2, "name", json!("Key"), "3 · Key", "2 sidechains"),
        (
            6,
            "name",
            json!("Part source"),
            "7 · Part source",
            "2 sidechains",
        ),
        (5, "name", json!("Conflict"), "6 · Conflict", "1 sidechain"),
    ] {
        let mut manifest = base.manifest().clone();
        manifest["tracks"][track][field] = listener;
        let mut ui = Inspector::new();
        let mut app = crate::Desktop::empty(None, vec![]);
        let document = base.with_manifest(manifest.clone()).unwrap();
        app.workspace = Some(crate::Workspace::new(document, &ui.ctx, false));
        let source = app.workspace.as_ref().unwrap().session.track_id(0).unwrap();
        move_mixed_transfer(&mut ui, &mut app, source, target);

        let (_, name) = target.split_once(" · ").unwrap();
        let notice = app.notice.as_ref().unwrap();
        assert!(!notice.error);
        assert_eq!(
            notice.message,
            format!("Moved 4 devices to {name}. Disconnected: {cut}. Deleted track Source."),
            "{field} on track {track}"
        );
        let session = &app.workspace.as_ref().unwrap().session;
        assert_eq!(session.track_index(source), None);
        let after = session.document().manifest().clone();

        app.dispatch(crate::Action::Undo, &ui.ctx);
        let session = &app.workspace.as_ref().unwrap().session;
        assert_eq!(session.document().manifest(), &manifest);
        assert!(!session.can_undo());
        app.dispatch(crate::Action::Redo, &ui.ctx);
        let session = &app.workspace.as_ref().unwrap().session;
        assert_eq!(session.document().manifest(), &after);
    }
}

#[test]
fn f0463_undo_and_redo_of_a_move_select_the_devices_on_the_track_that_has_them() {
    use crate::Action;

    let mut ui = Inspector::new();
    let mut app = crate::Desktop::empty(None, vec![]);
    app.workspace = Some(crate::Workspace::new(
        mixed_transfer_fixture(),
        &ui.ctx,
        false,
    ));
    let selection = |app: &crate::Desktop| {
        let workspace = app.workspace.as_ref().unwrap();
        let session = &workspace.session;
        let selected: Vec<_> = session
            .device_order()
            .filter(|&id| app.device_editor.is_selected(id))
            .collect();
        (
            workspace.selected_track(),
            app.device_editor.selected,
            selected,
        )
    };
    let session = &app.workspace.as_ref().unwrap().session;
    let source = session.track_id(0).unwrap();
    let destination = session.track_id(1).unwrap();
    let elsewhere = session.track_id(3).unwrap();
    let moved = [
        (DeviceKind::Midi, 0),
        (DeviceKind::Instrument, 0),
        (DeviceKind::Audio, 0),
        (DeviceKind::Audio, 1),
    ]
    .map(|(kind, slot)| session.device_id(source, kind, slot).unwrap());
    let sorted = |app: &crate::Desktop, ids: &[ndms_session::DeviceId]| {
        let session = &app.workspace.as_ref().unwrap().session;
        let order = session.device_order();
        order.filter(|id| ids.contains(id)).collect::<Vec<_>>()
    };
    app.dispatch(Action::SelectTrack(source), &ui.ctx);

    move_mixed_transfer(&mut ui, &mut app, source, "2 · Destination");
    let landed = selection(&app);
    assert_eq!(landed.0, Some(destination));
    assert_eq!(landed.2, sorted(&app, &moved));

    // An edit in between must not pull the selection back to the moved devices.
    app.dispatch(
        Action::Commands(vec![Command::SetTempo { bpm: 97.0 }]),
        &ui.ctx,
    );
    app.dispatch(Action::SelectTrack(elsewhere), &ui.ctx);
    app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(selection(&app).0, Some(elsewhere));

    for _ in 0..2 {
        app.dispatch(Action::Undo, &ui.ctx);
        let (track, main, devices) = selection(&app);
        assert_eq!(track, Some(source));
        assert_eq!(
            main,
            Some(moved[3]),
            "the Shift-click made Utility the main one"
        );
        assert_eq!(devices, sorted(&app, &moved));

        app.dispatch(Action::Redo, &ui.ctx);
        assert_eq!(selection(&app), landed);
    }

    // The card view must accept the selection that history restored.
    app.dispatch(Action::Undo, &ui.ctx);
    let workspace = app.workspace.as_ref().unwrap();
    std::mem::swap(&mut ui.editor, &mut app.device_editor);
    ui.frame(&workspace.session, source, None);
    assert!(moved.iter().all(|&id| ui.editor.is_selected(id)));
}

#[test]
fn f0463_a_copy_keeps_the_original_links_and_a_failed_move_keeps_the_selection() {
    use crate::Action;

    let ctx = test_context();
    let mut app = crate::Desktop::empty(None, vec![]);
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,
            "tracks":[
                {"name":"Lead","type":1,"devices":[{"builtinKind":4}],
                 "midiEffects":[{"kind":0,"ccDestDevice":0,"ccDestParam":0}]},
                {"name":"Bass","type":1},
                {"name":"Vocal","type":0}
            ]
        }))
        .unwrap();
    app.workspace = Some(crate::Workspace::new(document, &ctx, false));
    let session = &app.workspace.as_ref().unwrap().session;
    let [lead, bass, vocal] = [0, 1, 2].map(|index| session.track_id(index).unwrap());
    let arp = session.device_id(lead, DeviceKind::Midi, 0).unwrap();
    let utility = session.device_id(lead, DeviceKind::Audio, 0).unwrap();
    let before = session.document().manifest().clone();
    let stamp = session.stamp();
    let transfer = |device, track, copy| Command::TransferDeviceCard {
        device,
        track,
        index: 0,
        copy,
    };
    app.dispatch(Action::SelectTrack(lead), &ctx);
    app.device_editor
        .track_selection(Some((stamp.generation, lead)));
    app.device_editor.select_one(Some(utility));

    // The insert could move to an audio track, but the Arp cannot follow it.
    app.dispatch(
        Action::PanelCommands(
            stamp,
            vec![transfer(utility, vocal, false), transfer(arp, vocal, false)],
        ),
        &ctx,
    );
    assert!(app.notice.as_ref().unwrap().error);
    let workspace = app.workspace.as_ref().unwrap();
    assert_eq!(workspace.session.document().manifest(), &before);
    assert!(!workspace.session.can_undo());
    assert_eq!(workspace.selected_track(), Some(lead));
    assert_eq!(app.device_editor.selected, Some(utility));

    app.dispatch(
        Action::PanelCommands(stamp, vec![transfer(arp, bass, true)]),
        &ctx,
    );
    assert_eq!(
        app.notice.as_ref().unwrap().message,
        "Copied Arpeggiator to Bass. Not copied: 1 Arp CC assignment."
    );
    let workspace = app.workspace.as_ref().unwrap();
    assert_eq!(
        workspace.session.document().manifest()["tracks"][0],
        before["tracks"][0]
    );
    let copied = workspace.session.device_id(bass, DeviceKind::Midi, 0);
    assert_eq!(workspace.selected_track(), Some(bass));
    assert_eq!(app.device_editor.selected, copied);

    app.dispatch(Action::Undo, &ctx);
    let workspace = app.workspace.as_ref().unwrap();
    assert_eq!(workspace.session.document().manifest(), &before);
    assert_eq!(workspace.selected_track(), Some(lead));
    assert_eq!(app.device_editor.selected, Some(utility));
    app.dispatch(Action::Redo, &ctx);
    assert_eq!(app.workspace.as_ref().unwrap().selected_track(), Some(bass));
    assert_eq!(app.device_editor.selected, copied);
}

#[test]
fn f0463_plugin_and_custom_group_from_the_menu_then_ungroup_with_their_cards() {
    let (doc, state) = ProjectDocument::new()
        .with_plugin_state(&[7, 0, 255])
        .unwrap();
    let mut session = ProjectSession::new(doc.with_manifest(json!({
        "formatVersion":39,"tracks":[{"type":0,"devices":[
            {"builtinKind":4,"preset":{"id":"flat","name":"Flat","loaded":[0.0]}},
            {"builtinKind":-1,"pluginId":"missing","pluginName":"Absent","state":state,"bypassed":true},
            {"builtinKind":28,"state":state,"params":[0.25]},
            {"builtinKind":3}
        ],"automation":[{"target":3,"deviceIndex":1,"pluginParamId":"filter","points":[{"beat":0,"value":0.7}]}]}]
    })).unwrap());
    let track = session.track_id(0).unwrap();
    let before = session.document().manifest().clone();
    let survivor = session.device_id(track, DeviceKind::Audio, 3).unwrap();
    let mut ui = Inspector::new();
    let primary = PointerButton::Primary;
    ui.click(&session, track, "Utility", primary, Modifiers::NONE);
    ui.click(
        &session,
        track,
        "Custom Audio Effect",
        primary,
        Modifiers::SHIFT,
    );
    ui.click(
        &session,
        track,
        "Absent",
        PointerButton::Secondary,
        Modifiers::NONE,
    );
    let commands = ui.click(&session, track, "Group into rack", primary, Modifiers::NONE);
    assert_eq!(commands.len(), 1);
    session.apply_manual(session.stamp(), &commands).unwrap();
    ui.editor.prune_compare(&session);
    ui.frame(&session, track, None);
    let rack = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    assert!(ui.editor.is_selected(rack));
    let grouped = session.rack_state(rack).unwrap();
    let effects = &grouped.chains[0].effects;
    assert_eq!(effects[1].plugin_id, "missing");
    assert_eq!(effects[1].payload.bytes(), Some(&[7, 0, 255][..]));
    assert_eq!(effects[2].kind, 28);
    assert!(effects[2].bypassed);
    assert_eq!(
        session.device_id(track, DeviceKind::Audio, 1),
        Some(survivor)
    );
    let lane = &session.document().manifest()["tracks"][0]["automation"][0];
    assert_eq!(lane["chain"], 0);
    assert_eq!(lane["slot"], 1);
    assert_eq!(lane["pluginParamId"], "filter");
    ui.click(
        &session,
        track,
        "Audio Effect Rack",
        PointerButton::Secondary,
        Modifiers::NONE,
    );
    let commands = ui.click(&session, track, "Ungroup rack", primary, Modifiers::NONE);
    session.apply_manual(session.stamp(), &commands).unwrap();
    ui.editor.prune_compare(&session);
    ui.frame(&session, track, None);
    for slot in 0..3 {
        assert!(
            ui.editor
                .is_selected(session.device_id(track, DeviceKind::Audio, slot).unwrap())
        );
    }
    assert!(!ui.editor.is_selected(survivor));
    let restored = &session.document().manifest()["tracks"][0];
    assert_eq!(
        restored["devices"][0]["preset"],
        before["tracks"][0]["devices"][0]["preset"]
    );
    assert_eq!(restored["devices"][1]["pluginName"], "Absent");
    assert_eq!(restored["devices"][1]["state"], state);
    assert_eq!(restored["devices"][2]["state"], state);
    assert_eq!(restored["devices"][2]["params"], json!([0.25]));
    assert_ne!(restored["devices"][2]["bypassed"], true);
    assert_eq!(restored["automation"][0]["deviceIndex"], 1);
    assert_eq!(
        session.device_id(track, DeviceKind::Audio, 3),
        Some(survivor)
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.rack_state(rack).unwrap(), grouped);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
}

#[test]
fn duplicate_places_each_run_next_to_its_original_and_restores_selection_on_undo() {
    let mut session = ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,"tracks":[{"type":0,"devices":[
                    {"builtinKind":-1,"pluginId":"missing","pluginName":"Absent","bypassed":true},
                    {"builtinKind":4},{"builtinKind":5},{"builtinKind":3}
                ]}]
            }))
            .unwrap(),
    );
    let track = session.track_id(0).unwrap();
    let id =
        |session: &ProjectSession, slot| session.device_id(track, DeviceKind::Audio, slot).unwrap();
    let old = [0, 1, 2, 3].map(|slot| id(&session, slot));
    let mut ui = Inspector::new();
    ui.click(
        &session,
        track,
        "Absent",
        PointerButton::Primary,
        Modifiers::NONE,
    );
    ui.click(
        &session,
        track,
        "Audio Effect Rack",
        PointerButton::Primary,
        Modifiers::COMMAND,
    );
    ui.click(
        &session,
        track,
        "Absent",
        PointerButton::Secondary,
        Modifiers::NONE,
    );
    let commands = ui.click(
        &session,
        track,
        "Duplicate",
        PointerButton::Primary,
        Modifiers::NONE,
    );
    session.apply_manual(session.stamp(), &commands).unwrap();
    ui.frame(&session, track, None);
    assert_eq!([0, 2, 3, 5].map(|slot| id(&session, slot)), old);
    let copies = [1, 4].map(|slot| id(&session, slot));
    assert!(copies.iter().all(|id| ui.editor.is_selected(*id)));
    assert!(old.iter().all(|id| !ui.editor.is_selected(*id)));
    let devices = &session.document().manifest()["tracks"][0]["devices"];
    assert_eq!(devices[1], devices[0]);
    assert_eq!(devices[4], devices[3]);
    session.undo(session.stamp()).unwrap();
    ui.frame(&session, track, None);
    assert!(ui.editor.is_selected(old[0]) && ui.editor.is_selected(old[2]));
    session.redo(session.stamp()).unwrap();
    ui.frame(&session, track, None);
    assert!(copies.iter().all(|id| ui.editor.is_selected(*id)));
}

#[test]
fn f0463_menu_moves_unapproved_and_custom_effects_with_their_automation() {
    let (doc, state) = ProjectDocument::new()
        .with_plugin_state(&[7, 0, 255])
        .unwrap();
    let mut session = ProjectSession::new(doc.with_manifest(json!({
        "formatVersion":39,"tracks":[{"type":0,"devices":[
            {"builtinKind":-1,"pluginId":"missing","pluginName":"Absent","state":state,"bypassed":true},
            {"builtinKind":28,"state":state,"params":[0.25]},
            {"builtinKind":3}
        ],"automation":[{"target":3,"deviceIndex":0,"pluginParamId":"filter","points":[{"beat":0,"value":0.7}]},
            {"target":3,"deviceIndex":2,"paramIndex":0}]},
        {"type":0,"name":"Destination","devices":[{"builtinKind":4}]}]
    })).unwrap());
    let source = session.track_id(0).unwrap();
    let dest = session.track_id(1).unwrap();
    let before = session.document().manifest().clone();
    let original = [0, 1, 2].map(|slot| session.device_id(source, DeviceKind::Audio, slot));
    let other = session.device_id(dest, DeviceKind::Audio, 0);
    let mut ui = Inspector::new();
    let primary = PointerButton::Primary;
    ui.click(&session, source, "Absent", primary, Modifiers::NONE);
    ui.click(
        &session,
        source,
        "Custom Audio Effect",
        primary,
        Modifiers::SHIFT,
    );
    ui.click(
        &session,
        source,
        "Absent",
        PointerButton::Secondary,
        Modifiers::NONE,
    );
    ui.click(&session, source, "Move to track", primary, Modifiers::NONE);
    let commands = ui.click(&session, source, "Destination", primary, Modifiers::NONE);
    assert_eq!(commands.len(), 2);
    session.apply_manual(session.stamp(), &commands).unwrap();
    let after = session.document().manifest().clone();
    let tracks = &after["tracks"];
    assert_eq!(tracks[1]["devices"][1], before["tracks"][0]["devices"][0]);
    assert_eq!(tracks[1]["devices"][2], before["tracks"][0]["devices"][1]);
    assert_eq!(tracks[1]["automation"][0]["deviceIndex"], 1);
    assert_eq!(tracks[1]["automation"][0]["pluginParamId"], "filter");
    assert_eq!(tracks[0]["automation"][0]["deviceIndex"], 0);
    assert_eq!(session.device_id(source, DeviceKind::Audio, 0), original[2]);
    assert_eq!(
        [0, 1, 2].map(|slot| session.device_id(dest, DeviceKind::Audio, slot)),
        [other, original[0], original[1]]
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &after);
}

#[test]
fn f0463_focused_header_groups_and_ungroups_without_grouping_tracks() {
    group_keys(egui::Key::G)
}

#[test]
fn f2154_device_key_is_independent_of_track_key() {
    group_keys(egui::Key::J)
}

/// The chain takes the edit keys as they are bound (Nota DeviceChainView.Clipboard.cs 533–547).
#[test]
fn f2154_a_focused_device_takes_rebound_edit_keys() {
    let mut session = ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,"tracks":[{"type":0,"devices":[
                    {"builtinKind":-1,"pluginId":"missing","pluginName":"Absent","bypassed":true}]}]
            }))
            .unwrap(),
    );
    let track = session.track_id(0).unwrap();
    let mut ui = Inspector::new();
    let bound = |key| egui::KeyboardShortcut::new(Modifiers::NONE, key);
    let prefs = serde_json::from_value(json!({"shortcuts":{
        "edit.copy": bound(egui::Key::F5), "edit.paste": bound(egui::Key::F7),
        "edit.duplicate": bound(egui::Key::F8), "edit.delete": bound(egui::Key::F9)
    }}))
    .unwrap();
    crate::settings::editor_keys::install(&ui.ctx, &prefs);
    let (primary, none) = (PointerButton::Primary, Modifiers::NONE);
    let mut press = |session: &mut ProjectSession, key, modifiers| {
        ui.click(session, track, "Absent", primary, none);
        let input = RawInput {
            modifiers,
            events: vec![Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            }],
            ..Default::default()
        };
        let (_, commands) = ui.raw(session, track, input);
        if !commands.is_empty() {
            session.apply_manual(session.stamp(), &commands).unwrap();
        }
        let devices = &session.document().manifest()["tracks"][0]["devices"];
        devices.as_array().unwrap().len()
    };
    for (key, modifiers) in [
        (egui::Key::D, Modifiers::COMMAND),
        // The second key, Delete, stays as it was.
        (egui::Key::Backspace, none),
    ] {
        assert_eq!(press(&mut session, key, modifiers), 1, "{key:?}");
    }
    assert_eq!(press(&mut session, egui::Key::F8, none), 2);
    assert_eq!(press(&mut session, egui::Key::F9, none), 1);
    assert_eq!(press(&mut session, egui::Key::F5, none), 1);
    assert_eq!(press(&mut session, egui::Key::F7, none), 2);
}

fn group_keys(key: egui::Key) {
    use crate::{Desktop, View, Workspace};
    let mut ui = Inspector::new();
    let mut app = Desktop::empty(None, vec![]);
    app.show_welcome = false;
    app.view = View::Arrangement;
    app.workspace = Some(Workspace::new(ProjectDocument::new().with_manifest(json!({
        "formatVersion":39,"tracks":[{"type":0,"devices":[
            {"builtinKind":-1,"pluginId":"missing","pluginName":"Absent","bypassed":true}]},{"type":0}]
    })).unwrap(),&ui.ctx,false));
    let track = app.workspace.as_ref().unwrap().session.track_id(0).unwrap();
    if key != egui::Key::G {
        app.settings.current = serde_json::from_value(json!({"shortcuts":{
          "devices.group":egui::KeyboardShortcut::new(Modifiers::COMMAND,key),
          "devices.ungroup":egui::KeyboardShortcut::new(Modifiers::COMMAND|Modifiers::SHIFT,key)
        }}))
        .unwrap();
    }
    for (label, shift) in [("Absent", false), ("Audio Effect Rack", true)] {
        let session = &app.workspace.as_ref().unwrap().session;
        ui.click(
            session,
            track,
            label,
            PointerButton::Primary,
            Modifiers::NONE,
        );
        std::mem::swap(&mut ui.editor, &mut app.device_editor);
        let modifiers = Modifiers {
            shift,
            ..Modifiers::COMMAND
        };
        let input = RawInput {
            modifiers,
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(960.0, 1200.0))),
            events: [true, false]
                .map(|pressed| Event::Key {
                    key,
                    physical_key: None,
                    pressed,
                    repeat: false,
                    modifiers,
                })
                .into(),
            ..Default::default()
        };
        let mut commands = Vec::new();
        let mut actions = Vec::new();
        let _ = ui.ctx.run(input, |ctx| {
            app.shortcuts(ctx, &mut actions);
            let session = &app.workspace.as_ref().unwrap().session;
            app.device_editor.refresh(session, Some(track));
            egui::SidePanel::right("device-selection-test")
                .exact_width(248.0)
                .show(ctx, |ui| {
                    app.device_editor
                        .show(ui, session, Some(track), &mut commands);
                });
        });
        assert!(
            actions.is_empty(),
            "device keys must not change the track selection"
        );
        assert_eq!(commands.len(), 1, "{label}");
        let session = &mut app.workspace.as_mut().unwrap().session;
        session.apply_manual(session.stamp(), &commands).unwrap();
        let tracks = &session.document().manifest()["tracks"];
        assert_eq!(tracks.as_array().unwrap().len(), 2);
        assert_eq!(
            tracks[0]["devices"][0]["builtinKind"],
            if shift { -1 } else { 5 }
        );
        std::mem::swap(&mut ui.editor, &mut app.device_editor);
    }
}

#[test]
fn f0463_cut_and_paste_mixed_racks_and_pending_cards_are_two_undoable_edits() {
    let (doc, state) = ProjectDocument::new()
        .with_plugin_state(&[1, 2, 255])
        .unwrap();
    let mut session = ProjectSession::new(doc.with_manifest(json!({
        "formatVersion":39,"tracks":[{"type":1,
            "midiEffects":[{"kind":6},{"kind":7,"state":state}],
            "instrument":{"kind":-1,"pluginId":"instrument","pluginName":"Lead","state":state},
            "devices":[{"builtinKind":-1,"pluginId":"effect","pluginName":"Insert","state":state},
                {"builtinKind":28,"state":state},{"builtinKind":5}]},
            {"type":1,"instrument":{"kind":-2},"devices":[{"builtinKind":4}]}]
    })).unwrap());
    let source = session.track_id(0).unwrap();
    let dest = session.track_id(1).unwrap();
    let survivor = session.device_id(dest, DeviceKind::Audio, 0).unwrap();
    let before = session.document().manifest().clone();
    let mut ui = Inspector::new();
    ui.click(
        &session,
        source,
        "MIDI Effect Rack",
        PointerButton::Primary,
        Modifiers::NONE,
    );
    ui.click(
        &session,
        source,
        "Audio Effect Rack",
        PointerButton::Primary,
        Modifiers::SHIFT,
    );
    let keys = |event| RawInput {
        events: vec![event],
        ..Default::default()
    };
    let (_, commands) = ui.raw(&session, source, keys(Event::Cut));
    assert_eq!(commands.len(), 6);
    session.apply_manual(session.stamp(), &commands).unwrap();
    let cut = session.document().manifest().clone();
    assert_eq!(cut["tracks"][0]["instrument"]["kind"], -2);
    assert_eq!(cut["tracks"][0]["devices"], json!([]));
    assert_eq!(cut["tracks"][0]["midiEffects"], json!([]));
    ui.click(
        &session,
        dest,
        "Utility",
        PointerButton::Primary,
        Modifiers::NONE,
    );
    let (_, commands) = ui.raw(&session, dest, keys(Event::Paste(String::new())));
    assert_eq!(commands.len(), 6);
    session.apply_manual(session.stamp(), &commands).unwrap();
    ui.frame(&session, dest, None);
    let pasted = session.document().manifest().clone();
    let target = &pasted["tracks"][1];
    assert_eq!(target["midiEffects"], before["tracks"][0]["midiEffects"]);
    assert_eq!(target["instrument"], before["tracks"][0]["instrument"]);
    assert_eq!(
        target["devices"].as_array().unwrap()[1..],
        *before["tracks"][0]["devices"].as_array().unwrap()
    );
    assert_eq!(
        session.device_id(dest, DeviceKind::Audio, 0),
        Some(survivor)
    );
    assert!(!ui.editor.is_selected(survivor));
    assert_eq!(
        session
            .device_order()
            .filter(|id| ui.editor.is_selected(*id))
            .count(),
        6
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &cut);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    session.redo(session.stamp()).unwrap();
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &pasted);
}

#[test]
fn f1933_device_menu_groups_clipboard_actions_and_leaves_remove_last() {
    let mut session = fixture();
    let track = session.track_id(0).unwrap();
    let before = session.document().manifest().clone();
    let mut ui = Inspector::new();
    assert!(
        ui.click(
            &session,
            track,
            "Utility",
            PointerButton::Secondary,
            Modifiers::NONE
        )
        .is_empty()
    );
    let (mut shapes, _) = ui.frame(&session, track, None);
    shapes.reverse(); // The device card behind the menu also has a Remove button.
    let rows = [
        "Documentation",
        "Copy",
        "Cut",
        "Paste",
        "Duplicate",
        "Move to track",
        "Remove",
    ]
    .map(|label| text_position(&shapes, label).y);
    assert!(rows.windows(2).all(|pair| pair[0] < pair[1]), "{rows:?}");
    let commands = ui.click(
        &session,
        track,
        "Duplicate",
        PointerButton::Primary,
        Modifiers::NONE,
    );
    session.apply(session.stamp(), &commands).unwrap();
    let after = session.document().manifest().clone();
    assert_eq!(after["tracks"][0]["devices"].as_array().unwrap().len(), 3);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &after);
}

#[test]
fn f1647_ungroup_reports_only_discarded_settings_and_restores_the_rack_on_undo() {
    use ndms_session::{RackEdit, RackMappingTarget};
    for (mapping, mix, notice) in [
        (false, false, "Ungrouped 2 devices."),
        (true, false, "Ungrouped 2 devices. Removed macro mappings."),
        (false, true, "Ungrouped 2 devices. Removed chain settings."),
        (
            true,
            true,
            "Ungrouped 2 devices. Removed macro mappings and chain settings.",
        ),
    ] {
        let mut session = fixture();
        let track = session.track_id(1).unwrap();
        session
            .apply(
                session.stamp(),
                &[Command::GroupDeviceCards {
                    track,
                    midi: (0, 0),
                    instrument: false,
                    effects: (0, 2),
                }],
            )
            .unwrap();
        let rack = session.device_id(track, DeviceKind::Audio, 0).unwrap();
        let mut edits = Vec::new();
        if mix {
            edits.push(Command::EditRack {
                rack,
                edit: RackEdit::SetChainMix {
                    chain: 0,
                    volume: Some(0.25),
                    pan: None,
                    mute: None,
                    solo: None,
                    transpose: None,
                },
            });
        }
        if mapping {
            edits.push(Command::EditRack {
                rack,
                edit: RackEdit::AddMapping {
                    macro_index: 1,
                    target: RackMappingTarget::Selector,
                    min: 0.0,
                    max: 1.0,
                },
            });
        }
        session.apply(session.stamp(), &edits).unwrap();
        let before = session.rack_state(rack).unwrap();
        let mut ui = Inspector::new();
        ui.click(
            &session,
            track,
            "Audio Effect Rack",
            PointerButton::Secondary,
            Modifiers::NONE,
        );
        let commands = ui.click(
            &session,
            track,
            "Ungroup rack",
            PointerButton::Primary,
            Modifiers::NONE,
        );
        assert_eq!(commands.len(), 1, "{notice}");
        let revision = session.stamp().revision;
        session.apply_manual(session.stamp(), &commands).unwrap();
        assert_eq!(session.stamp().revision, revision + 1);
        let (shapes, _) = ui.frame(&session, track, None);
        assert!(find_text_position(&shapes, notice).is_some(), "{notice}");
        let after = session.document().manifest().clone();
        for (slot, kind) in [4, 16].into_iter().enumerate() {
            assert_eq!(after["tracks"][1]["devices"][slot]["builtinKind"], kind);
            assert!(
                ui.editor
                    .is_selected(session.device_id(track, DeviceKind::Audio, slot).unwrap())
            );
        }
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.rack_state(rack).unwrap(), before);
        let (shapes, _) = ui.frame(&session, track, None);
        assert!(find_text_position(&shapes, notice).is_none());
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &after);
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("ungroup.nota");
        ndms_storage::save_as(session.document(), &path).unwrap();
        let saved = ProjectDocument::open(&path).unwrap();
        assert_eq!(
            saved.manifest()["tracks"][1]["devices"],
            after["tracks"][1]["devices"]
        );
    }
}

#[test]
fn a_selection_that_cannot_be_grouped_says_why() {
    let session = ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39,
                "tracks": [
                    {
                        "type": 1,
                        "midiEffects": [{"kind": 0}, {"kind": 1}, {"kind": 7}],
                        "instrument": {"kind": 6},
                        "devices": [{"builtinKind": 4}, {"builtinKind": 3}, {"builtinKind": 5}]
                    },
                    {"type": 1, "instrument": {"kind": 3}, "devices": [{"builtinKind": 4}]}
                ]
            }))
            .unwrap(),
    );
    use DeviceKind::{Audio, Instrument, Midi};
    const APART: &str = "Select devices next to each other.";
    for (index, members, expected) in [
        (0, vec![], Err("Select devices to put them in a rack.")),
        (0, vec![(Audio, 0), (Audio, 2)], Err(APART)),
        (0, vec![(Midi, 0), (Instrument, 0)], Err(APART)),
        (0, vec![(Instrument, 0), (Audio, 1)], Err(APART)),
        (
            0,
            vec![(Midi, 0), (Audio, 0)],
            Err("Select the instrument too. MIDI and audio effects share only its rack."),
        ),
        (
            0,
            vec![(Audio, 1), (Audio, 2)],
            Err("A rack cannot go inside another rack."),
        ),
        (
            0,
            vec![(Midi, 1), (Midi, 2)],
            Err("A MIDI Effect Rack holds built-in MIDI effects only."),
        ),
        (
            1,
            vec![(Instrument, 0), (Audio, 0)],
            Err("This instrument cannot go in a rack."),
        ),
        (0, vec![(Audio, 0), (Audio, 1)], Ok((0, 2))),
    ] {
        let tracks = session.document().manifest()["tracks"].as_array().unwrap();
        let track = session.track_id(index).unwrap();
        let chain = Chain {
            session: &session,
            track,
            tracks,
            node: &tracks[index],
            len: 0,
            language: crate::settings::Language::English,
        };
        let selected: Vec<_> = chain_cards(chain)
            .into_iter()
            .filter(|card| members.contains(&(card.stage, card.slot)))
            .collect();
        assert_eq!(selected.len(), members.len());
        let group = group_selection(&selected, chain).map(|command| match command {
            Command::GroupDeviceCards { effects, .. } => effects,
            other => panic!("{other:?}"),
        });
        assert_eq!(group, expected, "{members:?}");
    }
}

// Nota DeviceChainView.Clipboard.cs, UngroupSelectedDevice.
#[test]
fn ungrouping_a_device_that_is_not_a_rack_says_what_to_select() {
    let session = fixture();
    let track = session.track_id(0).unwrap();
    let mut ui = Inspector::new();
    ui.click(
        &session,
        track,
        "Utility",
        PointerButton::Primary,
        Modifiers::NONE,
    );
    let modifiers = Modifiers::COMMAND | Modifiers::SHIFT;
    let input = RawInput {
        modifiers,
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(960.0, 1200.0))),
        events: vec![Event::Key {
            key: egui::Key::G,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }],
        ..Default::default()
    };
    let mut commands = Vec::new();
    ui.editor.refresh(&session, Some(track));
    let _ = ui.ctx.run(input, |ctx| {
        ui.editor.capture_group_shortcut(ctx, &Default::default());
        egui::SidePanel::right("device-selection-test")
            .exact_width(248.0)
            .show(ctx, |panel| {
                ui.editor.show(panel, &session, Some(track), &mut commands);
            });
    });
    assert!(commands.is_empty());
    let (shapes, _) = ui.frame(&session, track, None);
    text_position(&shapes, "Select a rack to take its devices out.");
}
