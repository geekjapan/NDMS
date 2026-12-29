// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

fn start(session: &mut ProjectSession) -> (ScriptPanel, Context) {
    let mut panel = ScriptPanel::default();
    let ctx = Context::default();
    let send = |panel: &mut ScriptPanel, session: &mut ProjectSession, intent| {
        panel.dispatch(
            ScriptAction {
                stamp: session.stamp(),
                intent,
            },
            session,
            &ctx,
            ScriptTransport::default(),
        );
    };
    send(&mut panel, session, Intent::Review(0));
    send(&mut panel, session, Intent::Approve);
    wait_for_approval(&mut panel, session, &ctx);
    send(&mut panel, session, Intent::Inspect);
    let deadline = Instant::now() + Duration::from_secs(5);
    while panel.pending.is_some() {
        assert!(Instant::now() < deadline);
        panel.poll(session, &ctx);
        std::thread::sleep(Duration::from_millis(1));
    }
    send(&mut panel, session, Intent::StartWatch);
    assert!(panel.watch.is_some());
    (panel, ctx)
}

fn poll(
    panel: &mut ScriptPanel,
    session: &mut ProjectSession,
    ctx: &Context,
    playing: bool,
    position_beats: f64,
) -> Result<Vec<String>, String> {
    let transport = ScriptTransport {
        playing,
        position_beats,
        ..Default::default()
    };
    panel.feedback = None;
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        panel.poll_with_transport(session, ctx, transport, None, None, &mut Default::default());
        if panel.pending.is_none() {
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }

    panel
        .feedback
        .take()
        .map(|r| r.map(|c| c.outcome.log))
        .transpose()
        .map(Option::unwrap_or_default)
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn approved_event_watch_drives_meter_and_section_listeners() {
    let (_root, _, mut session) = fixture(
        br#"
        on("bar", ({bar,beat}) => log(["bar",bar,beat]));
        on("beat", ({bar,beat}) => log(["beat",bar,beat]), {beat: 2});
        on("section", ({name,entering}) => log([name,entering]));
    "#,
    );
    let mut data = session.document().manifest().clone();
    data["transport"] = json!({"bpm":120, "meterMarkers":[
        {"bar":0,"numerator":4,"denominator":4},
        {"bar":1,"numerator":3,"denominator":8}
    ]});
    data["sections"] = json!([{"name":"B","start":5,"length":1}]);
    session.replace(session.document().clone().with_manifest(data).unwrap());
    let stamp = session.stamp();
    let (mut panel, ctx) = start(&mut session);
    let mut at =
        |playing, position| poll(&mut panel, &mut session, &ctx, playing, position).unwrap();
    assert!(at(false, 0.0).is_empty());
    assert_eq!(at(true, 0.0), [r#"["bar",1,1]"#]);
    assert!(at(true, 0.95).is_empty());
    assert_eq!(at(true, 1.0), [r#"["beat",1,2]"#]);
    assert!(at(true, 2.0).is_empty());
    assert_eq!(at(true, 4.0), [r#"["bar",2,1]"#]);
    assert_eq!(at(true, 4.5), [r#"["beat",2,2]"#]);
    assert_eq!(at(true, 5.0), [r#"["B",true]"#]);
    assert_eq!(at(true, 5.5), [r#"["bar",3,1]"#]);
    assert_eq!(at(true, 6.1), [r#"["B",false]"#]);
    assert_eq!(at(true, 0.0), [r#"["bar",1,1]"#]);
    assert!(at(false, 0.0).is_empty());
    assert_eq!(at(true, 0.0), [r#"["bar",1,1]"#]);
    assert_eq!(session.stamp(), stamp);
    assert!(!session.can_undo());
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn approved_event_watch_disables_only_the_repeatedly_failing_listener() {
    let (_root, _, mut session) = fixture(
        br#"
    on("beat", ({bar,beat}) => {
        if (bar === 1 && beat === 3) {log("reset");return;}
        throw new Error("bad beat");
    });
    on("bar", ({bar}) => log(bar), {bar:3});
    "#,
    );
    let (mut panel, ctx) = start(&mut session);
    let mut at = |position| poll(&mut panel, &mut session, &ctx, true, position);
    assert!(at(0.0).is_err());
    assert!(at(1.0).is_err());
    assert_eq!(at(2.0).unwrap(), ["reset"]);
    for position in [3.0, 4.0, 5.0] {
        assert!(at(position).is_err());
    }
    assert!(at(6.0).unwrap().is_empty());
    assert_eq!(at(8.0).unwrap(), ["3"]);
    assert!(panel.watch.is_some());
    assert!(!session.can_undo());
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn stopped_transport_clears_a_preview_even_when_all_handlers_are_disabled() {
    let (_root, _, mut session) = fixture(
        br#"
        on("beat", ({bar,beat}) => {
            if (bar === 1 && beat === 1) nota.set_tempo({bpm:144});
            else throw Error("stop");
        });
    "#,
    );
    let (mut panel, ctx) = start(&mut session);
    poll(&mut panel, &mut session, &ctx, true, 0.).unwrap();
    for beat in [1., 2., 3.] {
        assert!(poll(&mut panel, &mut session, &ctx, true, beat).is_err());
    }
    assert!(
        panel
            .watch
            .as_ref()
            .unwrap()
            .listener
            .preview(&session)
            .is_some()
    );
    poll(&mut panel, &mut session, &ctx, false, 3.).unwrap();
    assert!(
        panel
            .watch
            .as_ref()
            .unwrap()
            .listener
            .preview(&session)
            .is_none()
    );
    assert!(!session.can_undo());
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn tempo_watch_dispatches_in_the_edit_frame_without_triggering_itself() {
    let (_root, _, mut session) = fixture(
        br#"
        on("tempo", ({bpm}) => {
            log(bpm);
            if (bpm < 140) nota.set_tempo({bpm:bpm+1});
        }, {onStop:"keep"});
    "#,
    );
    let (mut panel, ctx) = start(&mut session);
    poll(&mut panel, &mut session, &ctx, false, 0.).unwrap();
    for bpm in [126., 132.] {
        session
            .apply(session.stamp(), &[Command::SetTempo { bpm }])
            .unwrap();
        panel.poll_with_transport(
            &mut session,
            &ctx,
            ScriptTransport::default(),
            None,
            None,
            &mut Default::default(),
        );
        assert!(panel.pending.is_some());
        assert_eq!(
            poll(&mut panel, &mut session, &ctx, false, 0.).unwrap(),
            [bpm.to_string()]
        );
        assert!(
            poll(&mut panel, &mut session, &ctx, false, 0.)
                .unwrap()
                .is_empty()
        );
        assert_eq!(session.document().manifest()["transport"]["bpm"], bpm + 1.);
    }
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn approved_event_watch_handles_tempo_and_separate_stop_modes() {
    let (_root, _, mut session) = fixture(
        br#"
    on("tempo", ({bpm}) => log(bpm));
    on("transportStart", () => nota.set_tempo({bpm:135}), {onStop:"keep"});
    on("transportStart", () => nota.set_tempo({bpm:145}));
    "#,
    );
    let mut data = session.document().manifest().clone();
    data["master"] = json!({"automation":[{"target":6,"points":[
        {"beat":0,"value":100},{"beat":4,"value":120}
    ]}]});
    session.replace(session.document().clone().with_manifest(data).unwrap());
    let (mut panel, ctx) = start(&mut session);
    assert!(
        poll(&mut panel, &mut session, &ctx, false, 0.)
            .unwrap()
            .is_empty()
    );
    let bpm = poll(&mut panel, &mut session, &ctx, false, 2.).unwrap();
    assert_eq!(bpm.len(), 1);
    assert!((bpm[0].parse::<f64>().unwrap() - 110.).abs() < 1e-9);
    assert_eq!(
        poll(&mut panel, &mut session, &ctx, true, 2.).unwrap(),
        ["135"]
    );
    assert_eq!(session.document().manifest()["transport"]["bpm"], 135.);
    let watch = panel.watch.as_ref().unwrap();
    assert_eq!(
        watch.listener.preview(&session).unwrap().manifest()["transport"]["bpm"],
        145.
    );
    poll(&mut panel, &mut session, &ctx, false, 2.).unwrap();
    assert!(
        panel
            .watch
            .as_ref()
            .unwrap()
            .listener
            .preview(&session)
            .is_none()
    );
    assert_eq!(session.document().manifest()["transport"]["bpm"], 135.);
    assert!(!session.can_undo());
    assert!(session.is_dirty());
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn kept_listener_edits_survive_save_and_unrelated_undo_redo_without_a_step() {
    let (root, _, mut session) = fixture(
        br#"
        on("midiCc", ({value}) => {
            const trackId = nota.get_overview().tracks[0].id;
            nota.set_track_volume({trackId, volume:0.25});
            nota.set_track_pan({trackId, pan:0.5});
            nota.set_track_color({trackId, colorIndex:7});
            nota.set_tempo({bpm:120 + value});
            if (value === 3) throw Error("abort");
        }, {onStop:"keep"});
    "#,
    );
    let mut manifest = session.document().manifest().clone();
    manifest["transport"] = json!({"bpm":120,"custom":91});
    manifest["tracks"] = json!([{"type":0,"name":"Start","volume":1.0,"unknown":37}]);
    session.replace(session.document().clone().with_manifest(manifest).unwrap());
    let track = session.track_id(0).unwrap();
    let (mut panel, ctx) = start(&mut session);
    let send = |panel: &mut ScriptPanel, session: &mut ProjectSession, value| {
        panel.midi_event(&ctx, Some(track), false, 0, 7, value);
        poll(panel, session, &ctx, false, 0.)
    };
    let check = |session: &ProjectSession, name: &str, tempo: f64| {
        let manifest = session.document().manifest();
        assert_eq!(manifest["transport"]["bpm"], tempo);
        assert_eq!(manifest["transport"]["custom"], 91);
        let row = &manifest["tracks"][0];
        assert_eq!(row["name"], name);
        assert_eq!(row["volume"], 0.25);
        assert_eq!(row["pan"], 0.5);
        assert_eq!(row["colorIndex"], 7);
        assert_eq!(row["unknown"], 37);
    };
    let rename = |session: &mut ProjectSession, name: &str| {
        session
            .apply(
                session.stamp(),
                &[Command::RenameTrack {
                    track,
                    name: name.into(),
                }],
            )
            .unwrap();
    };
    assert!(session.is_saved_revision());
    rename(&mut session, "First");
    rename(&mut session, "Second");
    session.undo(session.stamp()).unwrap();
    send(&mut panel, &mut session, 1).unwrap();
    check(&session, "First", 121.);
    assert!(session.is_dirty() && session.can_redo());
    session.redo(session.stamp()).unwrap();
    check(&session, "Second", 121.);
    send(&mut panel, &mut session, 2).unwrap();
    session.undo(session.stamp()).unwrap();
    check(&session, "First", 122.);
    session.undo(session.stamp()).unwrap();
    check(&session, "Start", 122.);
    assert!(!session.can_undo() && session.is_dirty());
    session.mark_saved();
    let stamp = session.stamp();
    assert!(send(&mut panel, &mut session, 3).is_err());
    assert_eq!(session.stamp(), stamp);
    assert!(session.is_saved_revision() && !session.is_dirty());
    session.redo(session.stamp()).unwrap();
    check(&session, "First", 122.);
    session.undo(session.stamp()).unwrap();
    assert!(session.is_saved_revision());
    rename(&mut session, "Saved");
    send(&mut panel, &mut session, 4).unwrap();
    panel.stop_event_watch();
    let path = root.path().join("Kept.nota");
    session
        .mark_saved_as(ndms_storage::save_as(session.document(), &path).unwrap())
        .unwrap();
    check(
        &ProjectSession::new(ProjectDocument::open(&path).unwrap()),
        "Saved",
        124.,
    );
    session.undo(session.stamp()).unwrap();
    check(&session, "Start", 124.);
    assert!(session.is_dirty());
    session.redo(session.stamp()).unwrap();
    assert!(session.is_saved_revision() && !session.is_dirty());
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn approved_event_watch_reports_midi_selection_and_accepted_session_launches() {
    use crate::{Workspace, arrangement::Selection, studio::StudioPlayback};
    let (_root,_,session)=fixture(br#"
        on("midiNote", ({pitch,velocity,on,channel,track})=>log([pitch,velocity,on,channel,track]), {pitch:60});
        on("midiCc", ({cc,value,channel,track})=>log([cc,value,channel,track]));
        on("selection", ({tracks,clips})=>log([tracks,clips.map(c=>[c.track,c.clip])]));
        on("clipLaunch", ({track,scene})=>log([track,scene]));
        on("sceneLaunch", ({scene})=>log(scene));
    "#);
    let mut data = session.document().manifest().clone();
    data["tracks"] = json!([{"type":1,"midiClips":[{"startBeat":1,"lengthBeats":2,"notes":[]}]}]);
    let mut ws = Workspace::new(
        session.document().clone().with_manifest(data).unwrap(),
        &Context::default(),
        false,
    );
    let track = ws.session.track_id(0).unwrap();
    let (mut panel, ctx) = start(&mut ws.session);
    panel.selection_changed(&ctx, &ws);
    assert!(
        poll(&mut panel, &mut ws.session, &ctx, false, 0.)
            .unwrap()
            .is_empty()
    );
    ws.arrangement.selection = Some(Selection {
        track,
        clip: Some(0),
    });
    panel.selection_changed(&ctx, &ws);
    assert_eq!(
        poll(&mut panel, &mut ws.session, &ctx, false, 0.).unwrap(),
        [json!([[track], [[track, 0]]]).to_string()]
    );
    panel.selection_changed(&ctx, &ws);
    panel.midi_event(&ctx, Some(track), true, 1, 59, 120);
    assert!(
        poll(&mut panel, &mut ws.session, &ctx, false, 0.)
            .unwrap()
            .is_empty()
    );
    panel.midi_event(&ctx, Some(track), true, 1, 60, 115);
    assert_eq!(
        poll(&mut panel, &mut ws.session, &ctx, false, 0.).unwrap(),
        [json!([60, 115, true, 2, track]).to_string()]
    );
    panel.midi_event(&ctx, Some(track), true, 1, 60, 0);
    assert_eq!(
        poll(&mut panel, &mut ws.session, &ctx, false, 0.).unwrap(),
        [json!([60, 0, false, 2, track]).to_string()]
    );
    for v in 0..=127 {
        panel.midi_event(&ctx, None, false, 15, 7, v);
    }
    assert_eq!(
        poll(&mut panel, &mut ws.session, &ctx, false, 0.).unwrap(),
        ["[7,127,16,-1]"]
    );
    panel.launched(&ctx, StudioPlayback::LaunchSlot { track, scene: 2 });
    assert_eq!(
        poll(&mut panel, &mut ws.session, &ctx, true, 0.).unwrap(),
        [json!([track, 2]).to_string()]
    );
    panel.launched(&ctx, StudioPlayback::LaunchScene(3));
    assert_eq!(
        poll(&mut panel, &mut ws.session, &ctx, true, 1.).unwrap(),
        ["3"]
    );
    panel.launched(&ctx, StudioPlayback::StopAll);
    assert!(
        poll(&mut panel, &mut ws.session, &ctx, false, 1.)
            .unwrap()
            .is_empty()
    );
    assert!(!ws.session.can_undo());
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn approved_event_watch_overlays_survive_an_unrelated_keep_and_user_edit() {
    use ndms_remote::Fader;
    let (_root, _, mut session) = fixture(
        br#"
        on("transportStart",()=>nota.set_track_volume({trackId:nota.get_overview().tracks[0].id,volume:0.25}));
        on("transportStart",()=>nota.set_track_pan({trackId:nota.get_overview().tracks[0].id,pan:0.75}));
        on("transportStart",()=>nota.set_tempo({bpm:130}),{onStop:"keep"});
        on("midiCc",({value})=>log(value));
    "#,
    );
    session
        .apply(
            session.stamp(),
            &[Command::CreateTrack {
                kind: ndms_session::TrackKind::Audio,
                name: "Input".into(),
            }],
        )
        .unwrap();
    session.replace(session.document().clone());
    let track = session.track_id(0).unwrap();
    let (mut panel, ctx) = start(&mut session);
    poll(&mut panel, &mut session, &ctx, false, 0.).unwrap();
    poll(&mut panel, &mut session, &ctx, true, 0.).unwrap();
    assert_eq!(
        panel.mix_previews(&session),
        &[(Fader::Volume(track), 0.25), (Fader::Pan(track), 0.75)]
    );
    assert_eq!(session.document().manifest()["transport"]["bpm"], 130.);
    panel.midi_event(&ctx, Some(track), false, 0, 7, 101);
    session
        .apply(session.stamp(), &[Command::SetVolume { track, value: 0.9 }])
        .unwrap();
    assert_eq!(
        poll(&mut panel, &mut session, &ctx, true, 0.).unwrap(),
        ["101"]
    );
    assert_eq!(panel.mix_previews(&session), &[(Fader::Pan(track), 0.75)]);
    poll(&mut panel, &mut session, &ctx, false, 0.).unwrap();
    assert!(panel.mix_previews(&session).is_empty());
    assert_eq!(session.document().manifest()["tracks"][0]["volume"], 0.9);
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn approved_event_watch_discards_stale_work_but_preserves_fresh_input_on_a_transport_edge() {
    let (_root, _, mut session) = fixture(
        br#"
        on("midiCc",({value})=>nota.set_tempo({bpm:80+value}),{onStop:"keep"});
    "#,
    );
    let (mut panel, ctx) = start(&mut session);
    panel.midi_event(&ctx, None, false, 0, 7, 1);
    panel.poll_with_transport(
        &mut session,
        &ctx,
        ScriptTransport::default(),
        None,
        None,
        &mut Default::default(),
    );
    assert!(panel.pending.is_some());
    session
        .apply(session.stamp(), &[Command::SetTempo { bpm: 150. }])
        .unwrap();
    panel.midi_event(&ctx, None, false, 0, 7, 2);
    poll(&mut panel, &mut session, &ctx, false, 0.).unwrap();
    assert_eq!(session.document().manifest()["transport"]["bpm"], 82.);
    panel.midi_event(&ctx, None, false, 0, 7, 3);
    panel.poll_with_transport(
        &mut session,
        &ctx,
        ScriptTransport::default(),
        None,
        None,
        &mut Default::default(),
    );
    assert!(panel.pending.is_some());
    poll(&mut panel, &mut session, &ctx, true, 0.).unwrap();
    assert_eq!(session.document().manifest()["transport"]["bpm"], 83.);
    session.undo(session.stamp()).unwrap();
    assert!(!session.can_undo());
    assert!(session.is_saved_revision());
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest()["transport"]["bpm"], 83.);
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn transport_stop_restores_playback_before_previewing_the_stop_handler() {
    use ndms_remote::Fader;
    let (_root,_,mut session) = fixture(br#"
        on("transportStart",()=>nota.set_track_volume({trackId:nota.get_overview().tracks[0].id,volume:0.25}));
        on("transportStop",()=>nota.set_track_pan({trackId:nota.get_overview().tracks[0].id,pan:0.75}));
        on("midiCc",()=>nota.set_track_volume({trackId:nota.get_overview().tracks[0].id,volume:0.5}));
    "#);
    session
        .apply(
            session.stamp(),
            &[Command::CreateTrack {
                kind: ndms_session::TrackKind::Audio,
                name: "Input".into(),
            }],
        )
        .unwrap();
    session.replace(session.document().clone());
    let track = session.track_id(0).unwrap();
    let original = session.document().manifest().clone();
    let (mut panel, ctx) = start(&mut session);
    poll(&mut panel, &mut session, &ctx, false, 0.).unwrap();
    poll(&mut panel, &mut session, &ctx, true, 0.).unwrap();
    assert_eq!(
        panel.mix_previews(&session),
        &[(Fader::Volume(track), 0.25)]
    );
    panel.midi_event(&ctx, Some(track), false, 0, 7, 1);
    poll(&mut panel, &mut session, &ctx, false, 2.).unwrap();
    assert_eq!(panel.mix_previews(&session), &[(Fader::Pan(track), 0.75)]);
    poll(&mut panel, &mut session, &ctx, true, 3.).unwrap();
    assert_eq!(
        panel.mix_previews(&session),
        &[(Fader::Volume(track), 0.25)]
    );
    panel.stop_event_watch();
    assert!(panel.mix_previews(&session).is_empty());
    assert_eq!(&original, session.document().manifest());
    assert!(!session.can_undo());
}

#[path = "value_watch.rs"]
mod value_watch;

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn event_watch_dashboard_shows_each_slot_and_stops_an_active_watch() {
    use egui::accesskit::{Action, ActionRequest, Role};

    let (_root, _, mut session) = fixture(
        br#"
        on("beat", () => { throw new Error("synthetic failure"); });
        on("beat", ({bar}) => {
            if (bar === 2) nota.set_tempo({bpm: 135});
            log("remaining");
        }, {beat: 1, onStop: "keep"});
        "#,
    );
    let stamp = session.stamp();
    let (mut panel, ctx) = start(&mut session);
    theme::install_offscreen(&ctx, false);
    ctx.enable_accesskit();
    let frame =
        |panel: &mut ScriptPanel, session: &mut ProjectSession, click: Option<egui::Event>| {
            let mut action = None;
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(310.0, 1500.0),
                    )),
                    events: click.into_iter().collect(),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        action = panel.show(ui, session, false, None, &Default::default(), None);
                    });
                },
            );
            if let Some(action) = action {
                panel.dispatch(action, session, &ctx, ScriptTransport::default());
            }
            output
        };
    let labels = |output: &egui::FullOutput| {
        output
            .shapes
            .iter()
            .filter_map(|shape| {
                let egui::Shape::Text(text) = &shape.shape else {
                    return None;
                };
                let bounds = text.galley.rect.translate(text.pos.to_vec2());
                shape
                    .clip_rect
                    .contains_rect(bounds)
                    .then(|| text.galley.text().to_owned())
            })
            .collect::<Vec<_>>()
    };
    let check = |panel: &mut ScriptPanel, session: &mut ProjectSession, expected: &[&str]| {
        let visible = labels(&frame(panel, session, None));
        for label in expected {
            assert!(visible.iter().any(|text| text == label), "missing {label}");
        }
        visible
    };

    let visible = check(
        &mut panel,
        &mut session,
        &[
            "Listens to",
            "Condition: Any",
            "Condition: beat = 1",
            "On stop: Restore",
            "On stop: Keep",
        ],
    );
    assert_eq!(
        visible.iter().filter(|text| *text == "Listening").count(),
        2
    );
    let advance = |panel: &mut ScriptPanel, session: &mut ProjectSession, position_beats| {
        panel.poll_with_transport(
            session,
            &ctx,
            ScriptTransport {
                playing: true,
                position_beats,
                ..Default::default()
            },
            None,
            None,
            &mut Default::default(),
        );
    };
    advance(&mut panel, &mut session, 0.0);
    check(&mut panel, &mut session, &["Running", "Queued"]);
    assert_eq!(
        poll(&mut panel, &mut session, &ctx, true, 0.0).unwrap(),
        ["remaining"]
    );
    let visible = check(&mut panel, &mut session, &["Consecutive failures: 1 / 3"]);
    assert!(
        visible
            .iter()
            .any(|text| text.contains("synthetic failure"))
    );
    for position in [1.0, 2.0] {
        assert!(poll(&mut panel, &mut session, &ctx, true, position).is_err());
    }
    check(
        &mut panel,
        &mut session,
        &["Disabled", "Consecutive failures: 3 / 3", "Listening"],
    );

    advance(&mut panel, &mut session, 4.0);
    let cancellation = panel
        .watch
        .as_ref()
        .unwrap()
        .listener
        .cancellation()
        .clone();
    let output = frame(&mut panel, &mut session, None);
    assert!(labels(&output).iter().any(|text| text == "Running"));
    let stop = output
        .platform_output
        .accesskit_update
        .unwrap()
        .nodes
        .into_iter()
        .find(|(_, node)| {
            node.role() == Role::Button
                && node.label() == Some("Stop event watch")
                && !node.is_disabled()
        })
        .unwrap()
        .0;
    frame(
        &mut panel,
        &mut session,
        Some(egui::Event::AccessKitActionRequest(ActionRequest {
            action: Action::Click,
            target: stop,
            data: None,
        })),
    );
    assert!(cancellation.is_cancelled());
    assert!(panel.watch.is_none());
    assert!(
        poll(&mut panel, &mut session, &ctx, true, 4.0)
            .unwrap()
            .is_empty()
    );
    let visible = check(&mut panel, &mut session, &["Start event watch"]);
    assert_eq!(visible.iter().filter(|text| *text == "Off").count(), 2);

    panel.start_event_watch(&session).unwrap();
    advance(&mut panel, &mut session, 4.0);
    let pending = &panel.pending.as_ref().unwrap().cancel;
    assert!(!pending.is_cancelled());
    let cancellation = pending.clone();
    panel.suspend_interaction();
    assert!(cancellation.is_cancelled());
    assert!(panel.watch.is_none());
    assert!(
        poll(&mut panel, &mut session, &ctx, true, 4.0)
            .unwrap()
            .is_empty()
    );
    assert_eq!(session.stamp(), stamp);
    assert!(!session.can_undo());
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn watching_during_playback_dispatches_one_start_on_the_first_poll() {
    let (_root, _, mut session) = fixture(
        br#"
        on("transportStart",({beat})=>log(["start",beat]));
        on("transportStop",({beat})=>log(["stop",beat]));
    "#,
    );
    let (mut panel, ctx) = start(&mut session);
    assert_eq!(
        poll(&mut panel, &mut session, &ctx, true, 3.5).unwrap(),
        [r#"["start",3.5]"#]
    );
    assert!(
        poll(&mut panel, &mut session, &ctx, true, 4.5)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        poll(&mut panel, &mut session, &ctx, false, 6.0).unwrap(),
        [r#"["stop",6]"#]
    );
    panel.stop_event_watch();
    let (mut panel, ctx) = start(&mut session);
    assert!(
        poll(&mut panel, &mut session, &ctx, false, 6.0)
            .unwrap()
            .is_empty()
    );
}

#[path = "listener_playback.rs"]
mod listener_playback;
