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
        panel.poll_with_transport(session, ctx, transport, None, None);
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
#[ignore = "requires sibling ndms-script-host and macOS sandbox"]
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
#[ignore = "requires sibling ndms-script-host and macOS sandbox"]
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
#[ignore = "requires sibling ndms-script-host and macOS sandbox"]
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
    assert!(session.can_undo());
}

#[test]
#[ignore = "requires sibling ndms-script-host and macOS sandbox"]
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
#[ignore = "requires sibling ndms-script-host and macOS sandbox"]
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
#[ignore = "requires sibling ndms-script-host and macOS sandbox"]
fn approved_event_watch_discards_stale_work_but_preserves_fresh_input_on_a_transport_edge() {
    let (_root, _, mut session) = fixture(
        br#"
        on("midiCc",({value})=>nota.set_tempo({bpm:80+value}),{onStop:"keep"});
    "#,
    );
    let (mut panel, ctx) = start(&mut session);
    panel.midi_event(&ctx, None, false, 0, 7, 1);
    panel.poll_with_transport(&mut session, &ctx, ScriptTransport::default(), None, None);
    assert!(panel.pending.is_some());
    session
        .apply(session.stamp(), &[Command::SetTempo { bpm: 150. }])
        .unwrap();
    panel.midi_event(&ctx, None, false, 0, 7, 2);
    poll(&mut panel, &mut session, &ctx, false, 0.).unwrap();
    assert_eq!(session.document().manifest()["transport"]["bpm"], 82.);
    panel.midi_event(&ctx, None, false, 0, 7, 3);
    panel.poll_with_transport(&mut session, &ctx, ScriptTransport::default(), None, None);
    assert!(panel.pending.is_some());
    poll(&mut panel, &mut session, &ctx, true, 0.).unwrap();
    assert_eq!(session.document().manifest()["transport"]["bpm"], 83.);
    session.undo(session.stamp()).unwrap();
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest()["transport"]["bpm"], 150.);
}

#[path = "value_watch.rs"]
mod value_watch;
