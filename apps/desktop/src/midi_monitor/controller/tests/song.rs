// SPDX-License-Identifier: AGPL-3.0-only

use super::gamepad_learn::{Input, pad};
use super::*;
use egui::accesskit::{Action, ActionRequest};
use ndms_session::{ControllerOverride as Change, ControllerTarget as Target, LaunchSource};
use serde_json::json;

fn song() -> ProjectSession {
    let tracks = (0..12)
        .map(|i| json!({"name":format!("Track {i}"),"type":0,"volume":0.5}))
        .collect::<Vec<_>>();
    ProjectSession::new(
        ndms_project::ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,"tracks":tracks
            }))
            .unwrap(),
    )
}

fn controller() -> Controller {
    let mut controller = Controller::default();
    controller.preferences.source = Some(Port {
        id: 1,
        name: "KL Essential 61 mk3 MIDI".into(),
    });
    controller.rematch_profile(&Catalog::default());
    controller.profile.pickup_choice = Some(false);
    controller.profile_actions_enabled = true;
    controller.connect_input(Subscription::synthetic_for_test());
    controller
}

fn pin(target: Target, number: u8) -> Command {
    Command::SetControllerOverride {
        target,
        change: Change::Pin {
            profile: "arturia.keylab-essential-61-mk3-daw".into(),
            control: format!("cc:1:{number}"),
            label: "Fader".into(),
        },
    }
}

fn poll(
    controller: &mut Controller,
    session: &ProjectSession,
    packets: &[[u8; 3]],
) -> Vec<Command> {
    controller.sync_project(Some(session));
    let now = midi_host_time();
    controller.queue_timed_for_test(session, packets.iter().map(|&p| (now, p)), true);
    controller.poll(
        &Context::default(),
        Some(session),
        session.track_id(0),
        true,
        &mut |_, _, _, _| {},
    )
}

fn frame(
    controller: &mut Controller,
    session: &ProjectSession,
    ctx: &Context,
    click: Option<&str>,
) -> Vec<Command> {
    draw(controller, session, ctx, click);
    poll(controller, session, &[])
}

fn draw(controller: &mut Controller, session: &ProjectSession, ctx: &Context, click: Option<&str>) {
    let mut events = vec![];
    for pass in 0..=usize::from(click.is_some()) {
        let output = ctx.run(
            egui::RawInput {
                events: std::mem::take(&mut events),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    controller.sync_project(Some(session));
                    controller.mapping_ui(ui, Some(session), session.track_id(0));
                });
            },
        );
        if pass == 0
            && let Some(label) = click
        {
            let tree = output.platform_output.accesskit_update.unwrap();
            let target = tree
                .nodes
                .iter()
                .find(|(_, node)| {
                    node.label().or_else(|| node.value()) == Some(label)
                        && node.supports_action(Action::Click)
                })
                .unwrap_or_else(|| {
                    panic!(
                        "{label} missing: {:?}",
                        tree.nodes
                            .iter()
                            .filter_map(|(_, n)| n.label().or_else(|| n.value()))
                            .collect::<Vec<_>>()
                    )
                })
                .0;
            events.push(egui::Event::AccessKitActionRequest(ActionRequest {
                target,
                action: Action::Click,
                data: None,
            }));
        }
    }
}

fn context() -> Context {
    let ctx = Context::default();
    crate::theme::install_offscreen(&ctx, false);
    ctx.enable_accesskit();
    ctx.style_mut(|style| style.animation_time = 0.);
    ctx
}

#[test]
fn unbind_reset_and_pin_from_monitor_survive_bank_changes_and_reopen() {
    let mut session = song();
    let first = session.track_id(0).unwrap();
    let mut c = controller();
    let ctx = context();
    assert!(
        matches!(&*poll(&mut c,&session,&[[0xb0,105,127]]),[Command::SetVolume{track,..}] if *track==first)
    );
    frame(&mut c, &session, &ctx, Some("Song controller assignments"));
    let edits = frame(&mut c, &session, &ctx, Some("Unbind"));
    session.apply_manual(session.stamp(), &edits).unwrap();
    assert!(poll(&mut c, &session, &[[0xb0, 105, 127]]).is_empty());
    let edits = frame(&mut c, &session, &ctx, Some("Back to default"));
    session.apply_manual(session.stamp(), &edits).unwrap();
    assert_eq!(poll(&mut c, &session, &[[0xb0, 105, 127]]).len(), 1);
    frame(&mut c, &session, &ctx, Some("Pin to control"));
    let edits = frame(&mut c, &session, &ctx, Some("CC 106 · Ch 1"));
    session.apply_manual(session.stamp(), &edits).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let copy = ndms_storage::save_as(session.document(), &dir.path().join("copy.nota")).unwrap();
    session.mark_saved_as(copy.clone()).unwrap();
    c.profile.follow_track(11);
    assert!(
        matches!(&*poll(&mut c,&session,&[[0xb0,106,127]]),[Command::SetVolume{track,..}] if *track==first)
    );
    session.undo(session.stamp()).unwrap();
    assert!(
        matches!(&*poll(&mut c,&session,&[[0xb0,106,127]]),[Command::SetVolume{track,..}] if *track!=first)
    );
    session.redo(session.stamp()).unwrap();
    assert!(
        matches!(&*poll(&mut c,&session,&[[0xb0,106,127]]),[Command::SetVolume{track,..}] if *track==first)
    );
    let reopened = ProjectSession::new(copy);
    let mut fresh = controller();
    assert!(
        matches!(&*poll(&mut fresh,&reopened,&[[0xb0,106,127]]),[Command::SetVolume{track,..}] if Some(*track)==reopened.track_id(0))
    );
    assert!(fresh.feedback.is_none() && fresh.preferences.bindings.is_empty());
}

#[test]
fn song_pins_never_grant_transport_or_output_and_buttons_latch() {
    let mut session = song();
    let track = session.track_id(4).unwrap();
    session
        .apply_manual(
            session.stamp(),
            &[
                pin(Target::Mute(track), 105),
                pin(Target::Record, 106),
                Command::SetControllerOverride {
                    target: Target::Play,
                    change: Change::Unbind,
                },
                Command::SetControllerOverride {
                    target: Target::Master,
                    change: Change::Unbind,
                },
            ],
        )
        .unwrap();
    let mut c = controller();
    assert!(
        matches!(&*poll(&mut c,&session,&[[0xb0,105,127],[0xb0,105,127]]),[Command::SetMute{track:t,value:true}] if *t==track)
    );
    assert!(
        poll(
            &mut c,
            &session,
            &[
                [0xb0, 105, 127],
                [0xb0, 106, 127],
                [0xb0, 21, 127],
                [0xb0, 113, 0]
            ]
        )
        .is_empty()
    );
    assert!(c.profile_action.is_none() && c.feedback.is_none());
    let ctx = context();
    frame(&mut c, &session, &ctx, Some("Song controller assignments"));
    frame(
        &mut c,
        &session,
        &ctx,
        Some("Allow this song’s transport buttons this session"),
    );
    poll(&mut c, &session, &[[0xb0, 106, 0], [0xb0, 106, 127]]);
    assert!(matches!(
        c.profile_action.take(),
        Some((ProfileAction::Record, _))
    ));
    let mut other = song();
    other
        .apply_manual(other.stamp(), &[pin(Target::Record, 106)])
        .unwrap();
    poll(&mut c, &other, &[[0xb0, 106, 127]]);
    assert!(c.profile_action.is_none() && c.feedback.is_none());
}

fn pressed(
    controller: &mut Controller,
    session: &ProjectSession,
    packets: &[[u8; 3]],
) -> Option<ProfileAction> {
    assert!(poll(controller, session, packets).is_empty());
    controller.profile_action.take().map(|(action, _)| action)
}

fn allow_transport(controller: &mut Controller, session: &ProjectSession) {
    let ctx = context();
    for label in [
        "Song controller assignments",
        "Allow this song’s transport buttons this session",
    ] {
        frame(controller, session, &ctx, Some(label));
    }
}

#[test]
fn f1037_play_stop_and_record_learn_a_note_or_cc_of_their_own() {
    for in_song in [false, true] {
        let mut session = song();
        let mut c = controller();
        poll(&mut c, &session, &[]);
        if in_song {
            frame(
                &mut c,
                &session,
                &context(),
                Some("Save MIDI Learn in song"),
            );
        }
        for (button, down, action) in [
            (Transport::Play, [0x99, 36, 100], ProfileAction::Play),
            (Transport::Stop, [0x99, 37, 100], ProfileAction::Stop),
            (Transport::Record, [0xb5, 20, 127], ProfileAction::Record),
        ] {
            let up = [down[0], down[1], 0];
            c.learn_target(LearnTarget::Transport(button));
            let edits = poll(&mut c, &session, &[down, up, down]);
            assert_eq!(edits.len(), usize::from(in_song));
            if in_song {
                assert!(c.profile_action.is_none());
                session.apply_manual(session.stamp(), &edits).unwrap();
            } else {
                // Only the press after the learned one plays.
                assert!(matches!(c.profile_action.take(), Some((a, _)) if a == action));
            }
            assert_eq!(pressed(&mut c, &session, &[up]), None);
            assert_eq!(pressed(&mut c, &session, &[down]), Some(action));
            assert_eq!(pressed(&mut c, &session, &[down]), None);
            assert_eq!(pressed(&mut c, &session, &[up]), None);
        }
        assert_eq!(c.preferences.bindings.len(), if in_song { 0 } else { 3 });

        // An open take keeps Stop and Record and refuses Play.
        for (packet, expected) in [
            ([0x99, 36, 100], None),
            ([0x99, 37, 100], Some(ProfileAction::Stop)),
            ([0xb5, 20, 127], Some(ProfileAction::Record)),
        ] {
            c.queue_timed_for_test(&session, [(midi_host_time(), packet)], true);
            let selected = session.track_id(0);
            let edits = c.poll(
                &Context::default(),
                Some(&session),
                selected,
                false,
                &mut |_, _, _, _| {},
            );
            assert!(edits.is_empty());
            assert_eq!(c.profile_action.take().map(|(action, _)| action), expected);
        }
    }
}

#[test]
fn f1037_a_song_file_presses_transport_only_after_consent_and_keeps_its_inversion() {
    let mut session = song();
    let stop = ndms_session::SongMidiTarget::Mixer(Target::Stop);
    let mapping = |invert| Command::SetSongMidiMapping {
        target: stop,
        mapping: Some(LaunchMapping {
            invert,
            ..LaunchMapping::new(LaunchSource::Note {
                channel: 9,
                number: 37,
            })
        }),
        name: "Stop".into(),
    };
    session
        .apply_manual(session.stamp(), &[mapping(false)])
        .unwrap();
    let (down, up) = ([0x99, 37, 100], [0x89, 37, 0]);
    let mut c = controller();
    assert_eq!(pressed(&mut c, &session, &[down, up]), None);
    allow_transport(&mut c, &session);
    assert_eq!(
        pressed(&mut c, &session, &[down]),
        Some(ProfileAction::Stop)
    );
    session
        .apply_manual(session.stamp(), &[mapping(true)])
        .unwrap();
    assert_eq!(pressed(&mut c, &session, &[up]), Some(ProfileAction::Stop));
    assert_eq!(pressed(&mut c, &session, &[down]), None);
    session.undo(session.stamp()).unwrap();
    session.undo(session.stamp()).unwrap();
    assert_eq!(pressed(&mut c, &session, &[up, down]), None);
    session.redo(session.stamp()).unwrap();
    assert_eq!(
        pressed(&mut c, &session, &[up, down]),
        Some(ProfileAction::Stop)
    );
    let mut other = song();
    other
        .apply_manual(other.stamp(), &[mapping(false)])
        .unwrap();
    assert_eq!(pressed(&mut c, &other, &[up, down]), None);
}

#[test]
fn f1037_gamepad_mappings_learned_into_a_song_work_on_another_computer() {
    const TRIGGER: usize = ndms_io::gamepad::STICK_AXES;
    let mut session = song();
    let track = session.track_id(3).unwrap();
    let mut c = controller();
    let mut input = Input::new();
    let hand = |buttons: &[usize], trigger| {
        let mut axes = [0.0; ndms_io::gamepad::AXES];
        axes[TRIGGER] = trigger;
        [pad(1, buttons, axes)]
    };
    let volume = |session: &ProjectSession| {
        session.document().manifest()["tracks"][3]["volume"]
            .as_f64()
            .unwrap()
    };
    input.drive(&mut c, &mut session, 16, &hand(&[], 0.0));
    input.learn(&mut c, LearnTarget::Fixed(track, Parameter::Gain));
    c.preferences
        .bind_gamepad(
            gamepad::PadControl::Axis(TRIGGER as u8),
            LearnTarget::Fixed(track, Parameter::Gain),
            &session,
            None,
        )
        .unwrap();
    c.pending = None;
    frame(
        &mut c,
        &session,
        &context(),
        Some("Save MIDI Learn in song"),
    );
    for (target, moved) in [
        (LearnTarget::Fixed(track, Parameter::Mute), hand(&[2], 0.0)),
        (LearnTarget::Transport(Transport::Stop), hand(&[1], 0.0)),
    ] {
        input.learn(&mut c, target);
        input.drive(&mut c, &mut session, 16, &moved);
        assert!(c.pending.is_none() && c.profile_action.is_none());
        input.drive(&mut c, &mut session, 16, &hand(&[], 0.0));
    }
    assert_eq!(session.song_midi_mappings().count(), 2);
    assert_eq!(c.preferences.bindings.len(), 1);
    input.drive(&mut c, &mut session, 16, &hand(&[1], 0.0));
    assert!(matches!(
        c.profile_action.take(),
        Some((ProfileAction::Stop, _))
    ));
    input.drive(&mut c, &mut session, 16, &hand(&[], 1.0));
    assert_eq!(volume(&session), 1.5);

    // A song mapping takes the place of this computer's mapping to the same control.
    let gain = c
        .song
        .learn(
            &session,
            LaunchSource::Cc {
                channel: 0,
                number: 31,
            },
            LearnTarget::Fixed(track, Parameter::Gain),
            None,
        )
        .unwrap();
    session.apply_manual(session.stamp(), &[gain]).unwrap();
    input.drive(&mut c, &mut session, 16, &hand(&[], 0.0));
    assert_eq!(volume(&session), 1.5);

    let dir = tempfile::tempdir().unwrap();
    let saved = ndms_storage::save_as(session.document(), &dir.path().join("pads.nota")).unwrap();
    let document = ndms_project::ProjectDocument::open(saved.root()).unwrap();
    let mut reopened = ProjectSession::new(document);
    let mut fresh = controller();
    let mut input = Input::new();
    let muted = |session: &ProjectSession| {
        session.document().manifest()["tracks"][3]["mute"] == json!(true)
    };
    input.drive(&mut fresh, &mut reopened, 16, &hand(&[], 0.0));
    input.drive(&mut fresh, &mut reopened, 16, &hand(&[1, 2], 0.0));
    assert!(muted(&reopened) && fresh.profile_action.is_none());
    input.drive(&mut fresh, &mut reopened, 16, &hand(&[], 0.0));
    input.drive(&mut fresh, &mut reopened, 16, &hand(&[2], 0.0));
    assert!(!muted(&reopened));
    allow_transport(&mut fresh, &reopened);
    input.sample(16, &hand(&[1, 2], 0.0));
    // A take refuses edits while Stop still acts on it.
    input.apply(&mut fresh, &mut reopened, (false, true));
    assert!(!muted(&reopened));
    assert!(matches!(
        fresh.profile_action.take(),
        Some((ProfileAction::Stop, _))
    ));
}

#[test]
fn pinned_transport_ends_a_take_that_refuses_every_other_command() {
    let mut session = song();
    session
        .apply_manual(
            session.stamp(),
            &[pin(Target::Stop, 105), pin(Target::Play, 106)],
        )
        .unwrap();
    let mut c = controller();
    let ctx = context();
    frame(&mut c, &session, &ctx, Some("Song controller assignments"));
    frame(
        &mut c,
        &session,
        &ctx,
        Some("Allow this song’s transport buttons this session"),
    );
    // An open take closes editing. Only commands that act on the take remain.
    let mut during_take = |packet: [u8; 3]| {
        c.queue_timed_for_test(&session, [(midi_host_time(), packet)], true);
        let edits = c.poll(
            &ctx,
            Some(&session),
            session.track_id(0),
            false,
            &mut |_, _, _, _| {},
        );
        assert!(edits.is_empty());
        c.profile_action.take().map(|(action, _)| action)
    };
    assert_eq!(during_take([0xb0, 106, 127]), None);
    assert_eq!(during_take([0xb0, 105, 127]), Some(ProfileAction::Stop));
}

#[test]
fn learn_into_song_with_range_removal_and_history_without_local_preferences() {
    let mut session = song();
    let mut c = controller();
    let ctx = context();
    frame(&mut c, &session, &ctx, Some("Save MIDI Learn in song"));
    frame(&mut c, &session, &ctx, Some("Learn"));
    let edits = poll(&mut c, &session, &[[0xb0, 21, 0], [0xb0, 21, 127]]);
    assert!(matches!(
        edits.as_slice(),
        [Command::SetSongMidiMapping { .. }]
    ));
    assert!(c.profile_action.is_none());
    session.apply_manual(session.stamp(), &edits).unwrap();
    assert!(c.preferences.bindings.is_empty());
    let edits = frame(&mut c, &session, &ctx, Some("Invert"));
    session.apply_manual(session.stamp(), &edits).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let doc = ndms_storage::save_as(session.document(), &dir.path().join("mapped.nota")).unwrap();
    let mut session = ProjectSession::new(doc);
    let mut c = controller();
    let first = session.track_id(0).unwrap();
    let commands = poll(&mut c, &session, &[[0xb0, 21, 127]]);
    assert!(
        matches!(commands.as_slice(),[Command::SetVolume{track,value}] if *track==first && *value==0.0)
    );
    assert!(c.profile_action.is_none() && c.feedback.is_none());
    let edits = frame(&mut c, &session, &context(), Some("Remove from song"));
    session.apply_manual(session.stamp(), &edits).unwrap();
    assert!(poll(&mut c, &session, &[[0xb0, 21, 0], [0xb0, 21, 127]]).is_empty());
    assert!(matches!(
        c.profile_action.take(),
        Some((ProfileAction::Play, _))
    ));
    session.undo(session.stamp()).unwrap();
    assert_eq!(poll(&mut c, &session, &[[0xb0, 21, 127]]).len(), 1);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.song_midi_mappings().count(), 0);
}

#[test]
fn nota_midi_learn_fans_out_without_releasing_notes_to_roles_or_tools() {
    let mut doc = song().document().clone();
    doc.edit_midi_map().unwrap().extend([
        json!({"Kind":3,"TrackIndex":2,"SourceKind":1,"Number":65,"RangeMin":0.2,"RangeMax":0.6}),
        json!({"Kind":5,"TrackIndex":3,"SourceKind":1,"Number":65}),
        json!({"Kind":30,"SourceKind":1,"Number":65,"Key":"malicious"}),
        json!({"Kind":10,"SourceKind":1,"Number":65}),
        json!({"Kind":6,"TrackIndex":1,"ScopeTrackIndex":0,"Number":65,"SourceKind":1}),
    ]);
    let session = ProjectSession::new(doc);
    let mut c = controller();
    let edits = poll(
        &mut c,
        &session,
        &[[0x90, 65, 127], [0x90, 65, 127], [0x80, 65, 0]],
    );
    assert_eq!(edits.len(), 2);
    assert!(edits.contains(&Command::SetMute {
        track: session.track_id(3).unwrap(),
        value: true
    }));
    assert!(edits.iter().any(|e|matches!(e,Command::SetVolume{track,value} if Some(*track)==session.track_id(2) && (*value-0.9).abs()<1e-10)));
    assert!(c.profile_action.is_none() && c.feedback.is_none());
}

#[test]
fn custom_song_learn_validates_the_program_again_after_reopen() {
    use ndms_session::DeviceKind;
    let mut session = song();
    let track = session.track_id(0).unwrap();
    let source = "export default device({params:{gain:number(0.5,0,1)},process(l,r){return [l*gain,r*gain];}});";
    session
        .apply(
            session.stamp(),
            &[Command::InsertCustomDevice {
                track: Some(track),
                kind: DeviceKind::Audio,
                index: 0,
                source: source.into(),
                samples: vec![],
            }],
        )
        .unwrap();
    let mut c = controller();
    let target = device::choices(&session, track)
        .into_iter()
        .find(|(_, name)| name.contains("Custom Audio Effect"))
        .unwrap()
        .0;
    frame(
        &mut c,
        &session,
        &context(),
        Some("Save MIDI Learn in song"),
    );
    c.learn_target(LearnTarget::Device(target));
    let edits = poll(&mut c, &session, &[[0xb1, 36, 0]]);
    session.apply_manual(session.stamp(), &edits).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let doc = ndms_storage::save_as(session.document(), &dir.path().join("custom.nota")).unwrap();
    let mut app = crate::Desktop::empty(None, vec![]);
    let ctx = context();
    app.replace(doc, &ctx);
    let mut c = controller();
    let session = &app.workspace.as_ref().unwrap().session;
    let commands = poll(&mut c, session, &[[0xb1, 36, 127]]);
    let [Command::SetCustomDeviceParameter { device, .. }] = commands.as_slice() else {
        panic!("Missing Custom edit: {commands:?}");
    };
    let device = *device;
    let before = session.stamp();
    app.dispatch(crate::Action::ControllerCommands(commands), &ctx);
    let session = &mut app.workspace.as_mut().unwrap().session;
    assert_eq!(session.stamp(), before);
    session
        .apply(
            session.stamp(),
            &[Command::SetCustomDeviceSource {
                device,
                source: source.replace("0.5", "0.2"),
            }],
        )
        .unwrap();
    // Nota CustomDeviceBody.cs:46 binds MIDI Learn to the parameter slot, so editing the
    // script keeps the slot mapped (dispatch still requires approval).
    let edited = poll(&mut c, session, &[[0xb1, 36, 127]]);
    assert_eq!(edited.len(), 1);
    let before_edited = session.stamp();
    app.dispatch(crate::Action::ControllerCommands(edited), &ctx);
    let session = &mut app.workspace.as_mut().unwrap().session;
    assert_eq!(session.stamp(), before_edited);
    session.undo(session.stamp()).unwrap();
    assert_eq!(poll(&mut c, session, &[[0xb1, 36, 127]]).len(), 1);
}

#[test]
fn custom_midi_and_instrument_controls_remain_distinct_from_builtin_midi_after_save_as() {
    use ndms_session::DeviceKind;
    let mut session = ProjectSession::new(
        ndms_project::ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,"tracks":[{"type":1,"name":"Synth","midiEffects":[{"kind":2}]}]
            }))
            .unwrap(),
    );
    let track = session.track_id(0).unwrap();
    let insert = |kind, source: &str| Command::InsertCustomDevice {
        track: Some(track),
        kind,
        index: 0,
        source: source.into(),
        samples: vec![],
    };
    session.apply(session.stamp(),&[
        insert(DeviceKind::Midi,"export default device({kind:'midi',params:{amount:number(50,0,100)},onNote(n){send({...n,pitch:n.pitch+amount/5});}});"),
        insert(DeviceKind::Instrument,"export default device({kind:'instrument',params:{level:number(0.25,0,1)},voice:{process(){return [level,level];}}});"),
    ]).unwrap();
    let targets = device::choices(&session, track);
    let mut c = controller();
    frame(
        &mut c,
        &session,
        &context(),
        Some("Save MIDI Learn in song"),
    );
    let built_in = session.device_id(track, DeviceKind::Midi, 1).unwrap();
    for (number, target) in [
        (
            15,
            targets
                .iter()
                .find(|(_, name)| name.contains("Custom MIDI Effect")),
        ),
        (
            16,
            targets
                .iter()
                .find(|(_, name)| name.contains("Custom Instrument")),
        ),
        (
            17,
            targets.iter().find(|(target, _)| {
                target
                    .card_parameter()
                    .is_some_and(|(id, _)| id == built_in)
            }),
        ),
    ] {
        let target = target.unwrap().0;
        c.learn_target(LearnTarget::Device(target));
        let commands = poll(&mut c, &session, &[[0xb1, number, 1]]);
        session.apply_manual(session.stamp(), &commands).unwrap();
    }
    let dir = tempfile::tempdir().unwrap();
    let copy = ndms_storage::save_as(session.document(), &dir.path().join("Learn.nota")).unwrap();
    let instrument = &copy.midi_map_rows()[1];
    assert_eq!(instrument["Kind"], 1);
    assert_eq!(instrument["ParamId"], "level");
    assert_eq!(instrument["DeviceIndex"], -1);
    let mut nota = copy.clone();
    let native = &mut nota.edit_midi_map().unwrap()[1];
    *native = json!({"Kind":1, "DeviceIndex":-1, "TrackIndex":0,
                  "ParamIndex":3, "ParamId":"level", "Channel":1, "Number":16,
                  "DisplayName":"Lead level", "SourceKind":0});
    let original = ProjectSession::new(nota);
    let expected = original
        .device_id(original.track_id(0).unwrap(), DeviceKind::Instrument, 0)
        .unwrap();
    let result = poll(&mut controller(), &original, &[[0xb1, 16, 127]]);
    assert!(
        matches!(result.as_slice(),[Command::SetCustomDeviceParameter{device,..}] if *device==expected)
    );
    let reopened = ProjectSession::new(copy);
    let track = reopened.track_id(0).unwrap();
    let mut c = controller();
    for (number, kind) in [(15, DeviceKind::Midi), (16, DeviceKind::Instrument)] {
        let expected = reopened.device_id(track, kind, 0).unwrap();
        let result = poll(&mut c, &reopened, &[[0xb1, number, 127]]);
        assert!(
            matches!(result.as_slice(),[Command::SetCustomDeviceParameter{device,..}] if *device==expected)
        );
    }
    let expected = reopened.device_id(track, DeviceKind::Midi, 1).unwrap();
    let result = poll(&mut c, &reopened, &[[0xb1, 17, 127]]);
    assert!(
        matches!(result.as_slice(),[Command::SetDeviceParameter{device,..}] if *device==expected)
    );
}

#[test]
fn a_built_in_instrument_control_is_saved_in_the_song_by_its_nota_id() {
    let mut session = ProjectSession::new(
        ndms_project::ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,"tracks":[{"type":1,"name":"Keys","instrument":{"kind":16}}]
            }))
            .unwrap(),
    );
    let track = session.track_id(0).unwrap();
    let (target, name) = device::choices(&session, track).swap_remove(1);
    assert_eq!(name, "1 Keys · hard");
    let mut c = controller();
    frame(
        &mut c,
        &session,
        &context(),
        Some("Save MIDI Learn in song"),
    );
    c.learn_target(LearnTarget::Device(target));
    let commands = poll(&mut c, &session, &[[0xb1, 16, 1]]);
    session.apply_manual(session.stamp(), &commands).unwrap();
    let row = session.document().midi_map_rows()[0].clone();
    assert_eq!(row["Kind"], 1);
    assert_eq!(row["DeviceIndex"], -1);
    assert_eq!(row["ParamIndex"], 1);
    assert_eq!(row["ParamId"], "hard");

    // The ID wins over a stale position, and an unknown ID binds nothing.
    for (id, expected) in [("hard", Some(1)), ("no-such-control", None)] {
        let mut song = session.document().clone();
        song.edit_midi_map().unwrap()[0] = json!({"Kind":1, "DeviceIndex":-1, "TrackIndex":0,
            "ParamIndex":3, "ParamId":id, "Channel":1, "Number":16,
            "DisplayName":"Lead", "SourceKind":0});
        let song = ProjectSession::new(song);
        let edits = poll(&mut controller(), &song, &[[0xb1, 16, 127]]);
        let index = edits.first().map(|edit| match edit {
            Command::SetDeviceParameter { index, .. } => *index,
            _ => panic!("{edit:?}"),
        });
        assert_eq!(index, expected, "{id}");
    }
}

// RhythmInstrumentCard.cs 154, 172 and 394 and MacroPanel.cs 168 bind these values.
#[test]
fn f1213_every_rhythm_value_learned_into_the_song_moves_only_itself_after_reopen() {
    use ndms_session::DeviceKind;
    let mut session = ProjectSession::new(
        ndms_project::ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,"tracks":[{"type":1,"name":"Drums","instrument":{"kind":12}}]
            }))
            .unwrap(),
    );
    let track = session.track_id(0).unwrap();
    let values = |session: &ProjectSession| {
        let node = &session.document().manifest()["tracks"][0]["instrument"];
        crate::devices_editor::learnable_parameters(
            session.document(),
            DeviceKind::Instrument,
            node,
        )
        .collect::<Vec<_>>()
    };
    let device = |session: &ProjectSession| {
        let track = session.track_id(0).unwrap();
        session.device_id(track, DeviceKind::Instrument, 0).unwrap()
    };
    let address = |at: usize| [0xb1 + (at / 100) as u8, (at % 100) as u8 + 1];
    let parameters = values(&session);
    assert!(parameters.len() > 50);
    let mut c = controller();
    frame(
        &mut c,
        &session,
        &context(),
        Some("Save MIDI Learn in song"),
    );
    for (at, (index, name, ..)) in parameters.iter().enumerate() {
        let target = device::Target::for_card(&session, track, device(&session), *index);
        c.learn_target(LearnTarget::Device(target.unwrap()));
        let [status, number] = address(at);
        let commands = poll(&mut c, &session, &[[status, number, 0]]);
        assert_eq!(commands.len(), 1, "{name}");
        session.apply_manual(session.stamp(), &commands).unwrap();
    }
    assert_eq!(values(&session), parameters);

    let dir = tempfile::tempdir().unwrap();
    let copy = ndms_storage::save_as(session.document(), &dir.path().join("Learn.nota")).unwrap();
    assert_eq!(copy.midi_map_rows().len(), parameters.len());
    let mut reopened = ProjectSession::new(copy);
    let mut c = controller();
    for (at, (index, name, current, low, high)) in parameters.iter().enumerate() {
        let before = values(&reopened);
        let [status, number] = address(at);
        let to = if (current - high).abs() < 1e-6 {
            0
        } else {
            127
        };
        let commands = poll(&mut c, &reopened, &[[status, number, to]]);
        assert!(
            matches!(commands.as_slice(), [Command::SetDeviceParameter { device: id, index: moved, .. }]
                if *id == device(&reopened) && moved == index),
            "{name}: {commands:?}"
        );
        reopened.apply_manual(reopened.stamp(), &commands).unwrap();
        for (old, new) in before.iter().zip(values(&reopened)) {
            if old.0 != *index {
                assert_eq!(*old, new, "{name} moved {}", old.1);
                continue;
            }
            let expected = if to == 0 { low } else { high };
            assert!(
                (new.2 - expected).abs() < 1e-3,
                "{name}: {} of {expected}",
                new.2
            );
        }
        reopened.undo(reopened.stamp()).unwrap();
        assert_eq!(values(&reopened), before, "{name}");
        // The control goes back too, so the next message is no jump from the undone value.
        poll(&mut c, &reopened, &[]);
    }
}

#[test]
fn mcp_surface_selection_requires_the_exact_saved_profile_and_shared_physical_input() {
    use crate::midi_monitor::Monitor;
    use ndms_mcp::ControllerAction;

    let session = song();
    let mut monitor = Monitor::default();
    monitor.select_script_controller_fixture(&session, 7);
    let uid = monitor.mcp_input(&session).unwrap();
    let set = |id: &str| ControllerAction::SetController {
        uid: uid.clone(),
        profile: Some(id.into()),
        enabled: Some(true),
        pickup: Some(true),
    };
    let inventory = MidiPortInfo {
        id: 7,
        name: "Synthetic input 7".into(),
    };
    monitor
        .controller
        .verify_profile_port(std::slice::from_ref(&inventory));
    assert!(monitor.mcp(&set("mcu"), &session, Some(&uid)).is_err());
    let mut storage = Storage::default();
    monitor.controller.owner_profiles = vec![OwnerProfile {
        source: monitor.controller.preferences.source.clone(),
        choice: Some("generic.mackie-control".into()),
        pickup: Some(false),
        paused: false,
    }];
    monitor.controller.save(&mut storage);
    monitor.controller = Controller::load(Some(&storage));
    monitor.select_script_controller_fixture(&session, 7);
    monitor.controller.profile.choice = Some("none".into());
    monitor.controller.rematch_profile(&monitor.profiles);
    monitor.controller.verify_profile_port(&[]);
    assert!(monitor.mcp(&set("mcu"), &session, Some(&uid)).is_err());
    monitor
        .controller
        .verify_profile_port(std::slice::from_ref(&inventory));
    for denied in [
        ("mcu", None),
        ("hui", Some(uid.as_str())),
        ("arturia.minilab-3-mcu", Some(uid.as_str())),
    ] {
        assert!(monitor.mcp(&set(denied.0), &session, denied.1).is_err());
    }
    assert_eq!(monitor.controller.profile.protocol(), None);
    let report = monitor.mcp(&set("mcu"), &session, Some(&uid)).unwrap();
    assert_eq!(report["protocol"], "mcu");
    assert_eq!(report["pickup"], true);
    assert!(monitor.controller.feedback.is_none());
    monitor.controller.feedback = Some(Feedback::new(FeedbackOutput::Synthetic(TestOutput {
        present: true,
        fail_at: None,
        packets: Vec::new(),
        copy: None,
    })));
    assert!(monitor.mcp(&set("none"), &session, Some(&uid)).is_err());
    let FeedbackOutput::Synthetic(ref output) = monitor.controller.feedback.take().unwrap().output
    else {
        panic!("expected synthetic output");
    };
    assert!(output.packets.is_empty());
    let plain = monitor.mcp(&set("none"), &session, Some(&uid)).unwrap();
    assert_eq!(plain["protocol"], "none");
    monitor
        .mcp(&set("generic.mackie-control"), &session, Some(&uid))
        .unwrap();
    assert!(monitor.mcp(&set("hui"), &session, Some(&uid)).is_err());
    assert_eq!(
        monitor.controller.profile.protocol(),
        Some(surface::Protocol::Mcu)
    );
    monitor
        .controller
        .verify_profile_port(&[inventory.clone(), inventory]);
    assert!(monitor.mcp(&set("mcu"), &session, Some(&uid)).is_err());
    monitor.controller.save(&mut storage);
    let mut local = Controller::load(Some(&storage));
    local.rematch_profile(&Catalog::default());
    assert_eq!(local.profile.protocol(), Some(surface::Protocol::Mcu));
    assert!(!local.profile.pickup_enabled());
    assert!(!local.input_connected());
}

#[test]
fn autosave_and_recovery_include_controller_only_edits_from_desktop_dispatch() {
    let dir = tempfile::tempdir().unwrap();
    let store = ndms_history::RecoveryStore::new(&dir.path().join("recovery"));
    let mut save = store.begin_session().unwrap();
    let ctx = context();
    let mut app = crate::Desktop::empty(None, vec![]);
    app.replace(song().document().clone(), &ctx);
    let session = &app.workspace.as_ref().unwrap().session;
    let track = session.track_id(2).unwrap();
    assert!(save.autosave(session.document(), None).unwrap());
    app.dispatch(
        crate::Action::ControllerCommands(vec![pin(Target::Pan(track), 105)]),
        &ctx,
    );
    let session = &app.workspace.as_ref().unwrap().session;
    assert!(session.is_dirty());
    assert!(save.autosave(session.document(), None).unwrap());
    assert!(!save.autosave(session.document(), None).unwrap());
    app.dispatch(crate::Action::Undo, &ctx);
    assert!(
        app.workspace
            .as_ref()
            .unwrap()
            .session
            .controller_overrides()
            .is_empty()
    );
    app.dispatch(crate::Action::Redo, &ctx);
    assert_eq!(
        app.workspace
            .as_ref()
            .unwrap()
            .session
            .controller_overrides()
            .len(),
        1
    );
    drop(save);
    let restored = store
        .discover()
        .unwrap()
        .unwrap()
        .restore(&dir.path().join("restored.nota"))
        .unwrap();
    let session = ProjectSession::new(restored);
    let commands = poll(&mut controller(), &session, &[[0xb0, 105, 127]]);
    assert!(
        matches!(commands.as_slice(),[Command::SetPan{track,value}] if Some(*track)==session.track_id(2) && *value==1.0)
    );
}

#[test]
fn learn_master_volume_from_the_song_picker_without_a_track_or_a_local_binding() {
    let mut session = ProjectSession::new(ndms_project::ProjectDocument::new());
    let ctx = context();
    let mut input = controller();
    for action in ["Save MIDI Learn in song", "Gain", "Master volume", "Learn"] {
        frame(&mut input, &session, &ctx, Some(action));
    }
    let commands = poll(&mut input, &session, &[[0xb1, 49, 1]]);
    session.apply_manual(session.stamp(), &commands).unwrap();
    assert_eq!(session.document().midi_map_rows()[0]["Kind"], 7);
    assert!(input.preferences.bindings.is_empty());
    assert_eq!(
        poll(&mut input, &session, &[[0xb1, 49, 127]]),
        [Command::SetMasterVolume { volume: 1.5 }]
    );
    session.undo(session.stamp()).unwrap();
    assert!(poll(&mut input, &session, &[[0xb1, 49, 0]]).is_empty());
}

#[test]
fn overlapping_local_and_song_notes_toggle_each_target_once_and_restore_on_undo() {
    let mut session = song();
    let track = session.track_id(0).unwrap();
    let mut c = controller();
    c.sync_project(Some(&session));
    for t in [
        LearnTarget::Selected(Parameter::Mute),
        LearnTarget::Fixed(track, Parameter::Mute),
        LearnTarget::Fixed(track, Parameter::Pan),
    ] {
        c.learn_target(t);
        assert!(poll(&mut c, &session, &[[0x90, 65, 90], [0x80, 65, 0]]).is_empty());
    }
    let play = |c: &mut Controller, s: &ProjectSession| {
        poll(c, s, &[[0x90, 65, 127], [0x90, 65, 127], [0x80, 65, 0]])
    };
    let mute = Command::SetMute { track, value: true };
    let pan = Command::SetPan { track, value: 1.0 };
    let local = play(&mut c, &session);
    assert!(local.contains(&mute) && local.contains(&pan), "{local:?}");
    let ctx = context();
    frame(&mut c, &session, &ctx, Some("Save MIDI Learn in song"));
    for p in [Parameter::Mute, Parameter::Solo] {
        c.learn_target(LearnTarget::Fixed(track, p));
        let edits = poll(&mut c, &session, &[[0x90, 65, 127], [0x80, 65, 0]]);
        assert!(matches!(
            edits.as_slice(),
            [Command::SetSongMidiMapping { .. }]
        ));
        session.apply_manual(session.stamp(), &edits).unwrap();
    }
    let commands = play(&mut c, &session);
    assert_eq!(commands.len(), 3, "{commands:?}");
    assert!(commands.contains(&mute) && commands.contains(&pan));
    assert!(commands.contains(&Command::SetSolo { track, value: true }));
    session.apply_manual(session.stamp(), &commands).unwrap();
    session.undo(session.stamp()).unwrap();
    assert_eq!(play(&mut c, &session), commands);
    session.undo(session.stamp()).unwrap();
    assert_eq!(play(&mut c, &session), local);
    session.redo(session.stamp()).unwrap();
    assert_eq!(play(&mut c, &session), commands);
}

#[test]
fn strip_pins_require_arm_consent_and_send_to_the_pinned_bus() {
    let mut project = ProjectSession::new(
        ndms_project::ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,"tracks":[{"name":"Track 0","type":0},{"type":2},{"type":2}]
            }))
            .unwrap(),
    );
    let track = project.track_id(0).unwrap();
    let mut c = controller();
    let ctx = context();
    frame(&mut c, &project, &ctx, Some("Song controller assignments"));
    frame(&mut c, &project, &ctx, Some("1 · Track 0 · Gain"));
    frame(&mut c, &project, &ctx, Some("1 · Track 0 · Arm"));
    frame(&mut c, &project, &ctx, Some("Pin to control"));
    let edits = frame(&mut c, &project, &ctx, Some("CC 105 · Ch 1"));
    assert!(
        matches!(edits.as_slice(),[Command::SetControllerOverride {target:Target::Arm(t),..}] if *t==track)
    );
    project.apply_manual(project.stamp(), &edits).unwrap();
    poll(&mut c, &project, &[[0xb0, 105, 127]]);
    assert!(c.profile_action.is_none());
    frame(
        &mut c,
        &project,
        &ctx,
        Some("Allow pinned arm buttons this session"),
    );
    poll(&mut c, &project, &[[0xb0, 105, 0], [0xb0, 105, 127]]);
    assert!(matches!(c.profile_action.take(),Some((ProfileAction::ArmStrip(t),_)) if t==track));
    project
        .apply_manual(
            project.stamp(),
            &[
                pin(Target::Select(track), 106),
                pin(Target::Send(track, 1), 107),
            ],
        )
        .unwrap();
    poll(&mut c, &project, &[[0xb0, 105, 0], [0xb0, 105, 127]]);
    assert!(c.profile_action.is_none());
    poll(&mut c, &project, &[[0xb0, 106, 127]]);
    assert!(matches!(c.profile_action.take(),Some((ProfileAction::SelectStrip(t),_)) if t==track));
    let edits = poll(&mut c, &project, &[[0xb0, 107, 127]]);
    assert!(matches!(edits.as_slice(),[Command::SetSend {track:t,bus:1,value:1.}] if *t==track));
    let with_send_pin = project.controller_overrides();
    assert_eq!(surface::send_level(&project, track, 1), Some(0.));
    project.apply_manual(project.stamp(), &edits).unwrap();
    assert_eq!(surface::send_level(&project, track, 1), Some(1.));
    project.undo(project.stamp()).unwrap();
    assert_eq!(surface::send_level(&project, track, 1), Some(1.));
    let remaining = project.controller_overrides();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].0, Target::Arm(track));
    project.redo(project.stamp()).unwrap();
    assert_eq!(project.controller_overrides(), with_send_pin);
    assert_eq!(surface::send_level(&project, track, 1), Some(1.));
}

#[test]
fn queued_packets_use_the_new_pin_in_a_separate_undo_step() {
    let mut project = song();
    let track = project.track_id(2).unwrap();
    let mut c = controller();
    c.sync_project(Some(&project));
    c.song_mapping_edit = Some((project.stamp(), pin(Target::Pan(track), 105)));
    let edit = poll(&mut c, &project, &[[0xb0, 105, 127]]);
    assert!(
        matches!(edit.as_slice(), [Command::SetControllerOverride { .. }]),
        "{edit:?}"
    );
    project.apply_manual(project.stamp(), &edit).unwrap();
    let edits = c.poll(
        &Context::default(),
        Some(&project),
        Some(track),
        true,
        &mut |_, _, _, _| {},
    );
    assert_eq!(edits, [Command::SetPan { track, value: 1.0 }]);
    project.apply_manual(project.stamp(), &edits).unwrap();
    project.undo(project.stamp()).unwrap();
    assert_eq!(poll(&mut c, &project, &[[0xb0, 105, 127]]), edits);
    project.undo(project.stamp()).unwrap();
    assert!(matches!(
        poll(&mut c, &project, &[[0xb0, 105, 127]]).as_slice(),
        [Command::SetVolume { .. }]
    ));
}

#[test]
fn shared_cc_in_a_saved_song_is_one_hardware_edit_then_relearn_moves_only_one_target() {
    let mut project = song();
    let cc = |number| Control {
        kind: Kind::Cc,
        channel: 0,
        number,
    };
    let bind = |p: &ProjectSession, track, parameter, number| {
        super::super::song::bind(
            p,
            cc(number).launch_source().unwrap(),
            LearnTarget::Fixed(p.track_id(track).unwrap(), parameter),
            None,
        )
        .unwrap()
    };
    project
        .apply_manual(
            project.stamp(),
            &[
                bind(&project, 0, Parameter::Pan, 68),
                bind(&project, 1, Parameter::Gain, 68),
            ],
        )
        .unwrap();
    let temp = tempfile::tempdir().unwrap();
    let copy = ndms_storage::save_as(project.document(), &temp.path().join("shared.nota")).unwrap();
    let ctx = context();
    let mut app = crate::Desktop::empty(None, vec![]);
    app.replace(
        ndms_project::ProjectDocument::open(copy.root()).unwrap(),
        &ctx,
    );
    let mut c = controller();
    let p = &app.workspace.as_ref().unwrap().session;
    c.sync_project(Some(p));
    assert_eq!(p.song_midi_mappings().count(), 2);
    c.queue_timed_for_test(p, [(midi_host_time(), [0xb0, 68, 127])], true);
    let (edits, _, _, _) = c.poll_edits(
        &ctx,
        (Some(p), p.track_id(0)),
        (true, false),
        (None, None),
        &mut |_, _, _, _| {},
        None,
    );
    assert_eq!(edits.len(), 2);
    app.dispatch_hardware_controller_commands(edits, &ctx);
    let values = |app: &crate::Desktop| {
        let p = &app.workspace.as_ref().unwrap().session;
        let t = &p.document().manifest()["tracks"];
        (
            t[0]["pan"].as_f64().unwrap_or(0.0),
            t[1]["volume"].as_f64().unwrap(),
        )
    };
    assert_eq!(values(&app), (1.0, 1.5));
    app.dispatch(crate::Action::Undo, &ctx);
    assert_eq!(values(&app), (0.0, 0.5));
    app.dispatch(crate::Action::Redo, &ctx);
    assert_eq!(values(&app), (1.0, 1.5));
    let p = &app.workspace.as_ref().unwrap().session;
    let edit = bind(p, 1, Parameter::Gain, 69);
    app.dispatch(crate::Action::ControllerCommands(vec![edit]), &ctx);
    let p = &app.workspace.as_ref().unwrap().session;
    assert_eq!(
        poll(&mut c, p, &[[0xb0, 68, 0]]),
        [Command::SetPan {
            track: p.track_id(0).unwrap(),
            value: -1.
        }]
    );
    assert_eq!(
        poll(&mut c, p, &[[0xb0, 69, 0]]),
        [Command::SetVolume {
            track: p.track_id(1).unwrap(),
            value: 0.
        }]
    );
    app.dispatch(crate::Action::Undo, &ctx);
    let p = &app.workspace.as_ref().unwrap().session;
    assert_eq!(poll(&mut c, p, &[[0xb0, 68, 0]]).len(), 2);
    assert!(poll(&mut c, p, &[[0xb0, 69, 0]]).is_empty());
}

#[test]
fn only_local_track_free_edits_set_defaults_and_the_first_strip_edit_takes_a_song_copy() {
    let mut first = song();
    let mut c = controller();
    let ctx = context();
    frame(&mut c, &first, &ctx, Some("Song controller assignments"));
    frame(&mut c, &first, &ctx, Some("1 · Track 0 · Gain"));
    frame(&mut c, &first, &ctx, Some("Master volume"));
    frame(&mut c, &first, &ctx, Some("Pin to control"));
    let edits = frame(&mut c, &first, &ctx, Some("CC 105 · Ch 1"));
    first.apply_manual(first.stamp(), &edits).unwrap();
    assert!(matches!(
        poll(&mut c, &first, &[[0xb0, 105, 0]]).as_slice(),
        [Command::SetMasterVolume { .. }]
    ));
    let mut storage = Storage::default();
    c.save(&mut storage);
    let mut external = song();
    external
        .apply_manual(external.stamp(), &[pin(Target::Play, 105)])
        .unwrap();
    let mut fresh = Controller::load(Some(&storage));
    fresh.rematch_profile(&Catalog::default());
    fresh.profile_actions_enabled = true;
    fresh.profile.pickup_choice = Some(false);
    assert!(poll(&mut fresh, &external, &[[0xb0, 105, 127]]).is_empty());
    assert!(fresh.profile_action.is_none() && fresh.feedback.is_none());
    fresh.save(&mut storage);
    let mut fresh = Controller::load(Some(&storage));
    fresh.rematch_profile(&Catalog::default());
    fresh.profile.pickup_choice = Some(false);
    let mut second = song();
    assert!(matches!(
        poll(&mut fresh, &second, &[[0xb0, 105, 0]]).as_slice(),
        [Command::SetMasterVolume { .. }]
    ));
    assert!(!second.is_dirty());
    let ctx = context();
    frame(
        &mut fresh,
        &second,
        &ctx,
        Some("Song controller assignments"),
    );
    let edits = frame(&mut fresh, &second, &ctx, Some("Unbind"));
    second.apply_manual(second.stamp(), &edits).unwrap();
    assert_eq!(second.controller_overrides().len(), 2);
    let copy = second.document().clone();
    second.undo(second.stamp()).unwrap();
    assert!(second.controller_overrides().is_empty());
    assert!(matches!(
        poll(&mut fresh, &second, &[[0xb0, 105, 0]]).as_slice(),
        [Command::SetMasterVolume { .. }]
    ));
    let edits = frame(&mut fresh, &second, &ctx, Some("Back to default"));
    second.apply_manual(second.stamp(), &edits).unwrap();
    assert!(matches!(
        poll(&mut fresh, &second, &[[0xb0, 105, 0]]).as_slice(),
        [Command::SetVolume { .. }]
    ));
    second.undo(second.stamp()).unwrap();
    assert!(matches!(
        poll(&mut fresh, &second, &[[0xb0, 105, 0]]).as_slice(),
        [Command::SetMasterVolume { .. }]
    ));
    second.redo(second.stamp()).unwrap();
    assert!(matches!(
        poll(&mut fresh, &second, &[[0xb0, 105, 0]]).as_slice(),
        [Command::SetVolume { .. }]
    ));
    fresh.save(&mut storage);
    let mut cleared = Controller::load(Some(&storage));
    cleared.rematch_profile(&Catalog::default());
    cleared.profile.pickup_choice = Some(false);
    assert!(matches!(
        poll(&mut cleared, &song(), &[[0xb0, 105, 0]]).as_slice(),
        [Command::SetVolume { .. }]
    ));
    let reopened = ProjectSession::new(copy);
    assert!(matches!(
        poll(&mut controller(), &reopened, &[[0xb0, 105, 0]]).as_slice(),
        [Command::SetMasterVolume { .. }]
    ));
}

#[test]
fn a_song_rebind_takes_over_one_fixed_target_until_removed_or_undone() {
    let mut project = song();
    let track = project.track_id(0).unwrap();
    let mut c = controller();
    c.sync_project(Some(&project));
    let port = c.preferences.source.clone().unwrap();
    let cc = |number| Control {
        kind: Kind::Cc,
        channel: 0,
        number,
    };
    for p in [Parameter::Gain, Parameter::Pan] {
        c.preferences
            .bind(
                port.clone(),
                cc(30),
                LearnTarget::Fixed(track, p),
                &project,
                None,
            )
            .unwrap();
    }
    let move_pan = c
        .song
        .learn(
            &project,
            cc(31).launch_source().unwrap(),
            LearnTarget::Fixed(track, Parameter::Pan),
            None,
        )
        .unwrap();
    project.apply_manual(project.stamp(), &[move_pan]).unwrap();
    let old = |c: &mut Controller, p: &ProjectSession| poll(c, p, &[[0xb0, 30, 127]]);
    assert_eq!(
        old(&mut c, &project),
        [Command::SetVolume { track, value: 1.5 }]
    );
    assert_eq!(
        poll(&mut c, &project, &[[0xb0, 31, 127]]),
        [Command::SetPan { track, value: 1.0 }]
    );
    project.undo(project.stamp()).unwrap();
    assert_eq!(old(&mut c, &project).len(), 2);
    project.redo(project.stamp()).unwrap();
    let remove = frame(&mut c, &project, &context(), Some("Remove from song"));
    project.apply_manual(project.stamp(), &remove).unwrap();
    assert_eq!(old(&mut c, &project).len(), 2);
    assert_eq!(c.preferences.bindings.len(), 2);
}

impl crate::midi_monitor::Monitor {
    pub(crate) fn learned_labels_for_test(&self) -> Vec<String> {
        let bindings = self.controller.preferences.bindings.iter();
        bindings.map(|binding| binding.label(None)).collect()
    }

    pub(crate) fn queue_controller_for_test(
        &mut self,
        session: &ProjectSession,
        packets: &[[u8; 3]],
    ) {
        let now = midi_host_time();
        self.controller.preferences.source = Some(Port {
            id: 1,
            name: "Synthetic pads".into(),
        });
        self.controller
            .queue_timed_for_test(session, packets.iter().map(|&p| (now, p)), true);
    }

    pub(crate) fn learn_phone_for_test(&mut self, session: &ProjectSession, target: &str) {
        let c = &mut self.controller;
        assert!(!c.input_connected());
        let ctx = context();
        if !c.song.learn {
            draw(c, session, &ctx, Some("Save MIDI Learn in song"));
        }
        assert!(c.song.learn);
        c.picker = match target {
            "Gain" => LearnPicker::Mixer(Parameter::Gain),
            "Pan" => LearnPicker::Mixer(Parameter::Pan),
            "Master" => LearnPicker::Master,
            "Stop" => LearnPicker::Transport(Transport::Stop),
            _ => panic!("unexpected test target"),
        };
        draw(c, session, &ctx, Some("Learn"));
        assert!(c.pending.is_some());
    }
}

#[test]
fn f0772_phone_learn_requires_local_consent_and_binds_only_the_first_new_touch() {
    let mut session = song();
    let track = session.track_id(0).unwrap();
    let mut monitor = crate::midi_monitor::Monitor::default();
    let source = LaunchSource::Phone {
        number: 20,
        scope: Some(track),
    };
    let movement = || {
        vec![ndms_remote::PhoneMove {
            source,
            value: 0.25,
            default: None,
        }]
    };
    monitor.phone_controls(&session, false, true);
    assert!(
        monitor
            .phone_commands(&session, movement(), true, Some(u64::MAX), false)
            .is_empty()
    );
    monitor.set_phone_connected(true);
    assert!(!monitor.phone_controls(&session, false, true).learning);
    monitor.learn_phone_for_test(&session, "Gain");
    assert!(monitor.phone_controls(&session, false, true).learning);
    let recording = monitor.phone_controls(&session, true, true);
    assert!(!recording.learning && recording.pending.is_none());
    assert!(
        monitor
            .phone_controls(&session, false, true)
            .pending
            .is_some()
    );
    assert!(
        monitor
            .phone_commands(&session, movement(), true, Some(0), false)
            .is_empty()
    );
    let commands = monitor.phone_commands(&session, movement(), true, Some(u64::MAX), false);
    assert_eq!(commands.len(), 1);
    assert!(
        monitor
            .phone_commands(&session, movement(), true, Some(u64::MAX), false)
            .is_empty()
    );
    session.apply_manual(session.stamp(), &commands).unwrap();
    monitor.learn_phone_for_test(&session, "Pan");
    let commands = monitor.phone_commands(&session, movement(), true, Some(u64::MAX), false);
    session.apply_manual(session.stamp(), &commands).unwrap();
    let commands = monitor.phone_commands(&session, movement(), false, None, true);
    assert_eq!(commands.len(), 2);
    assert!(
        commands
            .iter()
            .any(|cmd| matches!(cmd, Command::SetVolume { value: 0.375, .. }))
    );
    assert!(
        commands
            .iter()
            .any(|cmd| matches!(cmd, Command::SetPan { value: -0.5, .. }))
    );
    monitor.learn_phone_for_test(&session, "Master");
    monitor.set_phone_connected(false);
    monitor.set_phone_connected(true);
    assert!(
        monitor
            .phone_controls(&session, false, true)
            .pending
            .is_none()
    );
    monitor.learn_phone_for_test(&session, "Stop");
    assert!(
        monitor
            .phone_commands(&session, movement(), true, Some(u64::MAX), false)
            .is_empty()
    );
}

/// FEATURES.md:1037 counts rack macros among the targets. RackCard.Macros.cs:95 binds the knobs.
#[test]
fn f1037_rack_macros_learn_for_the_app_or_the_song_on_every_kind_of_rack() {
    use ndms_session::{DeviceKind, RackEdit};
    let document = ndms_project::ProjectDocument::new()
        .with_manifest(json!({"formatVersion":39, "tracks":[{"type":1}]}))
        .unwrap();
    for (stage, builtin_kind) in [
        (DeviceKind::Instrument, 3),
        (DeviceKind::Instrument, 4),
        (DeviceKind::Audio, 5),
        (DeviceKind::Midi, 6),
    ] {
        for in_song in [false, true] {
            let mut session = ProjectSession::new(document.clone());
            let track = session.track_id(0).unwrap();
            let insert = Command::InsertDevice {
                track,
                kind: stage,
                builtin_kind,
                index: 0,
            };
            session.apply_manual(session.stamp(), &[insert]).unwrap();
            let rack = session.device_id(track, stage, 0).unwrap();
            let name = Command::EditRack {
                rack,
                edit: RackEdit::SetMacro {
                    index: 1,
                    value: Some(0.25),
                    name: Some("Tone".into()),
                },
            };
            session.apply_manual(session.stamp(), &[name]).unwrap();

            let (target, _) = device::choices(&session, track)
                .into_iter()
                .find(|(_, name)| name == "1 Rack · Macro 2 · Tone")
                .unwrap_or_else(|| panic!("{stage:?} {builtin_kind} has no macro targets"));
            let mut c = controller();
            let switch = in_song.then_some("Save MIDI Learn in song");
            frame(&mut c, &session, &context(), switch);
            c.learn_target(LearnTarget::Device(target));
            let learned = poll(&mut c, &session, &[[0xb1, 70, 32]]);
            assert_eq!(learned.len(), usize::from(in_song), "{learned:?}");
            if in_song {
                session.apply_manual(session.stamp(), &learned).unwrap();
                let row = &session.document().midi_map_rows()[0];
                let native = stage != DeviceKind::Midi;
                assert_eq!(row["Kind"], if native { 1 } else { 2 });
                assert_eq!(row["ParamIndex"], 1);
                assert_eq!(row["ParamId"].as_str(), native.then_some("macro2"));
                // Another copy of the app reads the row from the song.
                c = controller();
            }
            let moved = poll(&mut c, &session, &[[0xb1, 70, 32], [0xb1, 70, 127]]);
            session.apply_manual(session.stamp(), &moved).unwrap();
            let level = |session: &ProjectSession| {
                let state = session.rack_state(rack).unwrap();
                (state.macro_values[1], state.macro_names[1].clone())
            };
            assert_eq!(level(&session), (1.0, "Tone".into()), "{stage:?} {in_song}");
            session.undo(session.stamp()).unwrap();
            assert_eq!(level(&session), (0.25, "Tone".into()));
        }
    }
}

#[test]
fn f1037_removing_macro_row_resolved_by_param_id_deletes_that_macro_only() {
    use ndms_session::{DeviceKind, SongMidiTarget};
    for (row, expected_param) in [
        (
            json!({
                "Kind": 1,
                "TrackIndex": 0,
                "DeviceIndex": 0,
                "ParamIndex": 0,
                "ParamId": "macro3",
                "NdmsBuiltin": 5,
                "SourceKind": 0,
                "Channel": 0,
                "Number": 24,
                "RangeMin": 0.0,
                "RangeMax": 1.0,
                "Invert": false,
                "DisplayName": "Macro 3"
            }),
            2usize,
        ),
        (
            json!({
                "Kind": 0,
                "TrackIndex": 0,
                "DeviceIndex": 0,
                "ParamIndex": 1,
                "NdmsBuiltin": 5,
                "SourceKind": 0,
                "Channel": 0,
                "Number": 25,
                "RangeMin": 0.0,
                "RangeMax": 1.0,
                "Invert": false,
                "DisplayName": "Macro 2"
            }),
            1usize,
        ),
    ] {
        let mut document = ndms_project::ProjectDocument::new()
            .with_manifest(json!({"formatVersion":39, "tracks":[{"type":1,"name":"Track 1"}]}))
            .unwrap();
        let mut session = ProjectSession::new(document);
        let track = session.track_id(0).unwrap();
        session
            .apply_manual(
                session.stamp(),
                &[Command::InsertDevice {
                    track,
                    kind: DeviceKind::Audio,
                    builtin_kind: 5,
                    index: 0,
                }],
            )
            .unwrap();
        document = session.document().clone();
        document.edit_midi_map().unwrap().push(row);
        let mut session = ProjectSession::new(document);
        let mut c = controller();
        let edits = frame(&mut c, &session, &context(), Some("Remove from song"));
        assert!(matches!(
            edits.as_slice(),
            [Command::SetSongMidiMapping {
                target: SongMidiTarget::Device { parameter, .. },
                mapping: None,
                ..
            }] if *parameter == expected_param
        ));
        session.apply_manual(session.stamp(), &edits).unwrap();
        assert_eq!(session.song_midi_mappings().count(), 0);
        assert!(session.document().midi_map_rows().is_empty());
    }
}

mod menu;
mod programs;
mod targets;

// MidiLearnService.SaveMappings writes every rack control to midimap.json, so a song opens
// with them on another computer. NDMS kept them in this computer's settings only.
#[test]
fn rack_controls_learned_into_a_song_work_after_it_is_opened_elsewhere() {
    use ndms_racks::{Chain, Child, Payload, RackKind, RackState};
    use ndms_session::{DeviceKind, RhythmEdit};
    let child = |kind| Child {
        kind,
        ..Default::default()
    };
    let mut drum = RackState::empty(RackKind::Drum);
    drum.chains.push(Chain {
        trigger: 60,
        instrument: child(6),
        effects: vec![child(4)],
        ..Default::default()
    });
    let mut keys = RackState::empty(RackKind::Instrument);
    keys.chains.push(Chain {
        instrument: child(0),
        midi: vec![child(4)],
        effects: vec![child(2), child(4)],
        ..Default::default()
    });
    keys.chains.push(Chain {
        instrument: Child {
            kind: 4,
            payload: Payload::Rack(Box::new(drum)),
            ..Default::default()
        },
        ..Default::default()
    });
    let mut notes = RackState::empty(RackKind::Midi);
    notes.chains.push(Chain {
        midi: vec![child(4)],
        ..Default::default()
    });
    let (document, keys) = ndms_project::ProjectDocument::new()
        .with_plugin_state(&keys.encode().unwrap())
        .unwrap();
    let (document, notes) = document
        .with_plugin_state(&notes.encode().unwrap())
        .unwrap();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([
        {"type":1,"name":"Keys","midiEffects":[{"kind":6,"state":notes}],
         "instrument":{"kind":3,"name":"Split","state":keys}},
        {"type":1,"name":"Beat","instrument":{"kind":12}}]);
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let beat = session.track_id(1).unwrap();
    session
        .apply_manual(
            session.stamp(),
            &[Command::EditRhythm {
                track: beat,
                edit: RhythmEdit::AddVoiceFx { voice: 1, kind: 4 },
            }],
        )
        .unwrap();

    let mut c = controller();
    let ctx = context();
    frame(&mut c, &session, &ctx, Some("Save MIDI Learn in song"));
    // One poll edits a device's own controls before those inside racks.
    let learned = [
        (1, "1 Rhythm · v0_tune", "v0_tune"),
        (0, "1 Rack · Gain", "Rack Volume"),
        (0, "1 Rack · Chain 2 · Gain", "Chain Volume"),
        (0, "1 Rack · Chain 1 · 2 Utility · Gain", "Gain"),
        (0, "1 Rack · Chain 1 · 1 Synth · cutoff", "cutoff"),
        (0, "1 Rack · Chain 2 · Pad 60 · 1 Utility · Gain", "Gain"),
        (
            0,
            "1 Rack · Chain 2 · Pad 60 · 1 Volt · fil1freq",
            "fil1freq",
        ),
        (0, "1 Rack · Chain 1 · 1 Velocity · Drive", "Drive"),
        (1, "Rhythm · Voice 2 · 1 Utility · Gain", "Gain"),
        // The MIDI Effect Rack comes first here too.
        (0, "1 Rack · Macro 3", "Macro 3"),
    ];
    let choices = |session: &ProjectSession| {
        (0..2)
            .flat_map(|index| {
                device::choices(session, session.track_id(index).unwrap())
                    .into_iter()
                    .map(move |(target, name)| (index, target, name))
            })
            .collect::<Vec<_>>()
    };
    let all = choices(&session);
    let named = |track, name: &str| {
        all.iter()
            .filter(|(at, _, label)| *at == track && label == name)
            .map(|(_, target, _)| *target)
            .collect::<Vec<_>>()
    };
    for (index, (track, label, name)) in learned.iter().enumerate() {
        // The MIDI Effect Rack comes first. Both racks have a Velocity in chain 1.
        let target = *named(*track, label).first().unwrap_or_else(|| {
            panic!(
                "{label}: {:?}",
                all.iter().map(|c| &c.2).collect::<Vec<_>>()
            )
        });
        c.learn_target(LearnTarget::Device(target));
        let commands = poll(&mut c, &session, &[[0xb1, 40 + index as u8, 1]]);
        assert!(
            matches!(commands.as_slice(), [Command::SetSongMidiMapping { name: saved, .. }] if saved == name),
            "{label}: {commands:?}"
        );
        session.apply_manual(session.stamp(), &commands).unwrap();
    }

    // MidiLearn.cs has no address for a MIDI effect of an Instrument Rack.
    let macros_only = *named(0, "1 Rack · Chain 1 · 1 Velocity · Drive")
        .last()
        .unwrap();
    c.learn_target(LearnTarget::Device(macros_only));
    assert!(poll(&mut c, &session, &[[0xb1, 60, 1]]).is_empty());
    assert!(
        c.learn_error
            .is_some_and(|text| text.contains("rack macro"))
    );

    let folder = tempfile::tempdir().unwrap();
    let copy =
        ndms_storage::save_as(session.document(), &folder.path().join("racks.nota")).unwrap();
    let mut reopened = ProjectSession::new(copy);
    let values = |session: &ProjectSession| {
        let track = session.track_id(0).unwrap();
        let rack = |kind| {
            session
                .rack_state(session.device_id(track, kind, 0).unwrap())
                .unwrap()
        };
        let (split, notes) = (rack(DeviceKind::Instrument), rack(DeviceKind::Midi));
        let pad = split.chains[1].instrument.payload.rack().unwrap().chains[0].clone();
        let voice = session
            .rhythm_voice_fx(session.track_id(1).unwrap(), 1)
            .unwrap();
        json!([
            ndms_instruments::read_parameter_values(
                session.document(),
                &session.document().manifest()["tracks"][1]["instrument"]
            )
            .unwrap(),
            split.volume,
            split.chains[1].gain,
            split.chains[0].effects[1].params,
            format!("{:?}", split.chains[0].instrument),
            pad.effects[0].params,
            format!("{:?}", pad.instrument),
            notes.chains[0].midi[0].params,
            voice[0].parameters,
            notes.macro_values,
        ])
    };
    let before = values(&reopened);
    let mut elsewhere = controller();
    let packets: Vec<_> = (0..learned.len() as u8)
        .map(|index| [0xb1, 40 + index, 127])
        .collect();
    let commands = poll(&mut elsewhere, &reopened, &packets);
    assert_eq!(commands.len(), learned.len(), "{commands:?}");
    for (index, command) in commands.iter().enumerate() {
        let prior = values(&reopened);
        reopened
            .apply_manual(reopened.stamp(), std::slice::from_ref(command))
            .unwrap();
        let next = values(&reopened);
        for (at, (prior, next)) in prior
            .as_array()
            .unwrap()
            .iter()
            .zip(next.as_array().unwrap())
            .enumerate()
        {
            assert_eq!(prior != next, at == index, "{} at {at}", learned[index].1);
        }
    }
    let after = values(&reopened);
    assert_eq!((&after[1], &after[2]), (&json!(2.0), &json!(2.0)));
    assert_eq!(after[3][0], 24.0);
    assert_eq!(after[5][0], 24.0);
    assert_eq!(after[8][0], 24.0);
    assert_eq!(after[9][2], 1.0);
    for _ in &commands {
        reopened.undo(reopened.stamp()).unwrap();
    }
    assert_eq!(values(&reopened), before);
}
