// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{
    self, Context, Event, Modifiers, PointerButton, Pos2, RawInput, Rect, epaint::ClippedShape,
};
use ndms_project::ProjectDocument;
use ndms_session::{Command, DeviceKind, ProjectSession, TrackId};
use serde_json::json;

use crate::devices_editor::{
    DeviceEditor,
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

#[test]
fn a_move_cannot_silently_disconnect_a_direct_or_nested_sidechain() {
    let session = ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39, "tracks":[
                    {"type":0, "devices":[{"builtinKind":1,"sidechainSource":1}]},
                    {"type":0, "name":"Detector"}, {"type":0,"name":"Safe"}]
            }))
            .unwrap(),
    );
    let track = session.track_id(0).unwrap();
    let mut ui = Inspector::new();
    for (name, button) in [
        ("Compressor", PointerButton::Secondary),
        ("Move to track", PointerButton::Primary),
        ("Detector (sidechain source)", PointerButton::Primary),
    ] {
        assert!(
            ui.click(&session, track, name, button, Modifiers::NONE)
                .is_empty()
        );
    }
    let nested = json!({"nestedSidechains":[
        {"host":1,"source":2},{"host":-1000,"source":1},{"host":0,"source":-1}
    ]});
    use ndms_session::effect_uses_sidechain;
    assert!(effect_uses_sidechain(&nested, DeviceKind::Audio, 1, 2));
    assert!(effect_uses_sidechain(&nested, DeviceKind::Midi, 0, 1));
    assert!(!effect_uses_sidechain(&nested, DeviceKind::Audio, 0, 1));
    assert!(!effect_uses_sidechain(&nested, DeviceKind::Midi, 0, 2));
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
