// SPDX-License-Identifier: AGPL-3.0-only
// Expected values are Nota's TrackTools.cs, MixerTools.cs, TransportTools.cs and
// InstrumentTools.cs with the engine calls behind them.

use super::*;

const MISSING: u64 = 9_999_999_999_999;

fn project(tracks: Value) -> ProjectSession {
    let document = ProjectDocument::new()
        .with_manifest(json!({"formatVersion": 39, "tracks": tracks}))
        .unwrap();
    ProjectSession::new(document)
}

fn rows(client: Client) -> Vec<Value> {
    let overview = result(&client.tool("get_overview", json!({}), None));
    overview["tracks"].as_array().unwrap().clone()
}

/// Each edit keeps its value while Undo takes back the rename before it, and Redo brings the
/// rename back (specs/069, EngineTransport.cpp:191-208, EngineRecordingInputs.cpp:95-124).
#[test]
fn f2203_f2195_f2248_live_controls_are_not_undo_steps() {
    let edits = [
        ("set_send", json!({"returnBus":0,"level":0.5})),
        ("set_track_mute", json!({"mute":true})),
        ("set_track_arm", json!({"armed":true})),
        ("set_track_solo", json!({"solo":true})),
        ("set_record_input", json!({"source":-1})),
        ("set_input_channels", json!({"channels":2})),
        ("set_track_input", json!({"first":3,"width":2})),
        (
            "set_loop",
            json!({"enabled":true,"startBeat":1,"endBeat":5}),
        ),
        ("set_metronome", json!({"enabled":true})),
    ];
    for (name, args) in edits {
        let mut session = project(json!([{"type":0,"name":"Before"},{"type":2,"returnIndex":0}]));
        let track = session.track_id(0).unwrap();
        let mut server = McpServer::start(0).unwrap();
        let live = |session: &ProjectSession| {
            let mut manifest = session.document().manifest().clone();
            manifest["tracks"][0]["name"] = Value::Null;
            manifest
        };
        let mut args = args;
        if !matches!(name, "set_loop" | "set_metronome") {
            args["trackId"] = json!(track);
        }
        owner(&mut server, &mut session, |client| {
            let rename = json!({"trackId":track,"name":"After"});
            assert_eq!(
                result(&client.tool("rename_track", rename, None)),
                Value::Null
            );
        });
        let before = live(&session);
        owner(&mut server, &mut session, |client| {
            assert_eq!(result(&client.tool(name, args, None)), Value::Null);
        });
        let changed = live(&session);
        assert_ne!(changed, before, "{name}");
        for (step, title) in [("undo", "Before"), ("redo", "After")] {
            owner(&mut server, &mut session, |client| {
                assert_eq!(result(&client.tool(step, json!({}), None)), true, "{name}");
                assert_eq!(rows(client)[0]["name"], title, "{name}");
            });
            assert_eq!(live(&session), changed, "{name} {step}");
        }
        owner(&mut server, &mut session, |client| {
            assert_eq!(result(&client.tool("undo", json!({}), None)), true);
            assert_eq!(
                result(&client.tool("undo", json!({}), None)),
                false,
                "{name}"
            );
        });
    }
}

/// A record source is a manifest position. Undo of a track move must keep the same source.
#[test]
fn f2248_undo_keeps_the_record_source_by_identity_and_never_opens_a_monitor() {
    let mut session = project(json!([
        {"type":0,"name":"Take"}, {"type":1,"name":"Source"}, {"type":0,"name":"Last"}
    ]));
    let ids: Vec<_> = (0..3).map(|i| session.track_id(i).unwrap()).collect();
    let source = |session: &ProjectSession| {
        let row = &session.document().manifest()["tracks"][session.track_index(ids[0]).unwrap()];
        let at = row["recordInput"].as_u64().unwrap() as usize;
        (at > 1).then(|| session.track_id(at - 2).unwrap())
    };
    let apply = |session: &mut ProjectSession, command| {
        session.apply(session.stamp(), &[command]).unwrap();
    };
    apply(
        &mut session,
        Command::MoveTrack {
            track: ids[1],
            index: 2,
        },
    );
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        let args = json!({"trackId":ids[0],"source":ids[1]});
        result(&client.tool("set_record_input", args, None));
    });
    assert_eq!(source(&session), Some(ids[1]));
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.track_index(ids[1]), Some(1));
    assert_eq!(source(&session), Some(ids[1]));

    // Monitor the track, stop, then choose the device. Undoing the stop must not listen to it.
    for value in [true, false] {
        let track = ids[0];
        apply(&mut session, Command::SetInputMonitor { track, value });
    }
    owner(&mut server, &mut session, |client| {
        let args = json!({"trackId":ids[0],"source":0});
        result(&client.tool("set_record_input", args, None));
    });
    session.undo(session.stamp()).unwrap();
    assert_eq!(source(&session), None);
    let row = &session.document().manifest()["tracks"][0];
    assert_eq!(row["monitor"], false);

    // The same holds for another channel of the device.
    let track = ids[0];
    apply(
        &mut session,
        Command::SetInputMonitor { track, value: true },
    );
    apply(
        &mut session,
        Command::SetInputMonitor {
            track,
            value: false,
        },
    );
    owner(&mut server, &mut session, |client| {
        let args = json!({"trackId":ids[0],"first":4,"width":1});
        result(&client.tool("set_track_input", args, None));
    });
    session.undo(session.stamp()).unwrap();
    let row = &session.document().manifest()["tracks"][0];
    assert_eq!(
        (&row["inputFirst"], &row["monitor"]),
        (&json!(4), &json!(false))
    );
}

#[test]
fn f2203_track_edits_clamp_and_pass_over_missing_tracks() {
    let mut session = project(json!([
        {"type":0,"name":"One"}, {"type":0,"name":"Two"}, {"type":3,"name":"Bus"},
        {"type":2,"name":"Echo","returnIndex":0}
    ]));
    let ids: Vec<_> = (0..4).map(|i| session.track_id(i).unwrap()).collect();
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        let call = |name: &str, args| result(&client.tool(name, args, None));
        let row = |index: usize| rows(client)[index].clone();
        for (asked, stored) in [(1.5, 1.), (-0.5, 0.)] {
            call("set_track_volume", json!({"trackId":ids[0],"volume":asked}));
            assert_eq!(row(0)["volume"], stored);
        }
        for (asked, stored) in [(4., 1.), (-4., -1.)] {
            call("set_track_pan", json!({"trackId":ids[0],"pan":asked}));
            assert_eq!(row(0)["pan"], stored);
        }
        let batch = json!({"edits":[
            {"name":"set_track_volume","arguments":{"trackId":ids[1],"volume":3}},
        ]});
        let refused = client.tool("apply_edits", batch, None);
        assert_eq!(refused["result"]["isError"], true);

        let order = || {
            let rows = rows(client);
            rows.iter()
                .map(|row| row["name"].as_str().unwrap().to_owned())
                .collect::<Vec<_>>()
        };
        call("move_track", json!({"trackId":ids[0],"toIndex":99}));
        assert_eq!(order(), ["Two", "Bus", "One", "Echo"]);
        call("move_track", json!({"trackId":ids[0],"toIndex":-3}));
        assert_eq!(order(), ["One", "Two", "Bus", "Echo"]);
        call("move_track", json!({"trackId":ids[3],"toIndex":0}));
        assert_eq!(order(), ["One", "Two", "Bus", "Echo"]);

        // An empty name returns to the one the window derives.
        call("rename_track", json!({"trackId":ids[1],"name":""}));
        assert_eq!(row(1)["name"], "");

        let before = rows(client);
        for (name, args) in [
            ("rename_track", json!({"name":"Gone"})),
            ("set_track_color", json!({"colorIndex":2})),
            ("set_piano_fold", json!({"on":true})),
            ("set_track_volume", json!({"volume":0.5})),
            ("set_track_pan", json!({"pan":0.5})),
            ("set_track_mute", json!({"mute":true})),
            ("set_track_solo", json!({"solo":true})),
            ("set_track_arm", json!({"armed":true})),
            ("move_track", json!({"toIndex":0})),
            ("set_track_group", json!({"groupId":ids[2]})),
            ("set_send", json!({"returnBus":0,"level":0.5})),
            ("set_record_input", json!({"source":0})),
            ("set_input_channels", json!({"channels":1})),
        ] {
            let mut args = args;
            args["trackId"] = json!(MISSING);
            assert_eq!(call(name, args), Value::Null, "{name}");
        }
        for (name, reads) in [
            ("remove_track", json!(false)),
            ("get_piano_fold", json!(false)),
            ("get_group_link", json!(false)),
            ("get_track_monitor", json!(false)),
            ("get_record_input", json!(0)),
            ("get_input_channels", json!(-1)),
        ] {
            assert_eq!(call(name, json!({"trackId":MISSING})), reads, "{name}");
        }
        assert_eq!(call("get_send", json!({"trackId":MISSING,"bus":0})), 0.);
        assert_eq!(call("get_send", json!({"trackId":ids[0],"bus":9})), 0.);
        for track in [json!(MISSING), json!(ids[0])] {
            let link = json!({"trackId":track,"on":true});
            assert_eq!(call("set_group_link", link), false);
            assert_eq!(call("ungroup", json!({"groupId":track})), Value::Null);
        }
        assert_eq!(rows(client), before);
        assert_eq!(result(&client.tool("undo", json!({}), None)), true);
        assert_eq!(row(1)["name"], "Two");
    });
}

#[test]
fn f2203_groups_skip_what_cannot_join_and_returns_stop_at_four() {
    let mut session = project(json!([
        {"type":3,"name":"Outer"}, {"type":0,"name":"Child","groupId":0},
        {"type":0,"name":"Loose"}, {"type":2,"returnIndex":0}
    ]));
    let ids: Vec<_> = (0..4).map(|i| session.track_id(i).unwrap()).collect();
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        let call = |name: &str, args| result(&client.tool(name, args, None));
        let before = rows(client);
        for none in [
            json!([]),
            json!([MISSING]),
            json!([ids[3]]),
            // The new group would sit in Outer and hold it.
            json!([ids[1], ids[0]]),
        ] {
            assert_eq!(call("group_tracks", json!({"trackIds":none})), -1);
        }
        for (track, group) in [(ids[0], ids[0]), (ids[2], ids[1]), (ids[3], ids[0])] {
            let args = json!({"trackId":track,"groupId":group});
            assert_eq!(call("set_track_group", args), Value::Null);
        }
        assert_eq!(rows(client), before);

        let group = call(
            "group_tracks",
            json!({"trackIds":[MISSING, ids[2], ids[3], ids[2]]}),
        );
        let tracks = rows(client);
        assert_eq!(tracks[2]["id"], group);
        assert_eq!(
            (&tracks[2]["name"], &tracks[2]["type"]),
            (&json!(""), &json!("group"))
        );
        assert_eq!(tracks[3]["groupId"], group);
        assert_eq!(call("undo", json!({})), true);
        assert_eq!(rows(client), before);

        call("set_track_group", json!({"trackId":ids[1],"groupId":-7}));
        assert_eq!(rows(client)[1]["groupId"], -1);

        for bus in 1..4 {
            let track = call("add_return_track", json!({}));
            let returns = call("list_returns", json!({}));
            assert_eq!(returns[bus], json!({"id":track,"name":"","bus":bus}));
        }
        assert_eq!(call("add_return_track", json!({})), 0);
        assert_eq!(call("list_returns", json!({})).as_array().unwrap().len(), 4);
        let group = call("add_group_track", json!({}));
        let row = rows(client).into_iter().find(|row| row["id"] == group);
        assert_eq!(row.unwrap()["name"], "");
    });
}

#[test]
fn p24_06_group_rejects_master_without_touching_either_history_direction() {
    for master_first in [false, true] {
        let mut session = project(json!([
            {"type":0,"name":"Original"},
            {"type":0,"name":"Second"}
        ]));
        let mut server = McpServer::start(0).unwrap();
        let snapshot = |session: &ProjectSession| session.document().manifest().clone();
        let original = snapshot(&session);
        let read = |client: Client| result(&client.tool("get_overview", json!({}), None));
        let initial = owner(&mut server, &mut session, read);
        let first = &initial["tracks"][0]["id"];
        let second = &initial["tracks"][1]["id"];
        let master = &initial["masterTrackId"];
        assert_eq!(master, 0);
        let rename = |client: Client, name: &str| {
            let args = json!({"trackId":first,"name":name});
            assert_eq!(
                result(&client.tool("rename_track", args, None)),
                Value::Null
            );
            read(client)
        };
        let middle_view = owner(&mut server, &mut session, |client| rename(client, "Middle"));
        let middle = snapshot(&session);
        let later_view = owner(&mut server, &mut session, |client| rename(client, "Later"));
        let later = snapshot(&session);
        let step = |client: Client, tool: &str, expected: &Value| {
            assert_eq!(result(&client.tool(tool, json!({}), None)), true);
            assert_eq!(&read(client), expected);
        };
        owner(&mut server, &mut session, |client| {
            step(client, "undo", &middle_view)
        });
        assert_eq!(snapshot(&session), middle);
        let stamp = session.stamp();
        owner(&mut server, &mut session, |client| {
            let args = if master_first {
                json!({"trackIds":[master, first]})
            } else {
                json!({"trackIds":[first, master]})
            };
            let before = client.tool("get_overview", json!({}), None);
            let rejected = client.tool("group_tracks", args, Some(recent(&before)));
            assert_eq!(rejected["result"]["isError"], true, "{rejected}");
            let after = client.tool("get_overview", json!({}), None);
            assert_eq!(recent(&after), recent(&before));
            assert_eq!(result(&after), middle_view);
        });
        assert_eq!(snapshot(&session), middle);
        assert_eq!(session.stamp(), stamp);
        for (tool, view, manifest) in [
            ("undo", &initial, &original),
            ("redo", &middle_view, &middle),
            ("redo", &later_view, &later),
        ] {
            owner(&mut server, &mut session, |client| step(client, tool, view));
            assert_eq!(&snapshot(&session), manifest);
        }
        let grouped_view = owner(&mut server, &mut session, |client| {
            let group =
                result(&client.tool("group_tracks", json!({"trackIds":[first, second]}), None));
            let grouped = read(client);
            let tracks = grouped["tracks"].as_array().unwrap();
            assert_eq!(tracks.len(), 3);
            for id in [first, second] {
                let member = tracks.iter().find(|row| &row["id"] == id).unwrap();
                assert_eq!(member["groupId"], group);
            }
            grouped
        });
        let grouped = snapshot(&session);
        assert_ne!(grouped, later);
        owner(&mut server, &mut session, |client| {
            step(client, "undo", &later_view)
        });
        assert_eq!(snapshot(&session), later);
        owner(&mut server, &mut session, |client| {
            step(client, "redo", &grouped_view)
        });
        assert_eq!(snapshot(&session), grouped);
    }
}

#[test]
fn f2204_a_new_instrument_track_is_unnamed_and_an_unknown_kind_is_a_volt() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        for (row, (asked, kind)) in [(0, 0), (20, 6), (77, 6), (-4, 6), (19, 19)]
            .into_iter()
            .enumerate()
        {
            let track = result(&client.tool("add_instrument_track", json!({"kind":asked}), None));
            let read = rows(client)[row].clone();
            assert_eq!(read["id"], track);
            assert_eq!(read["name"], "", "{asked}");
            assert_eq!(read["instrumentKind"], kind, "{asked}");
        }
    });
}

#[test]
fn f2198_sections_start_at_zero_and_drop_empty_ones() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        let sections = json!({"sections":[
            {"startBeat":8,"lengthBeats":4,"name":"Verse"},
            {"startBeat":-2,"lengthBeats":4,"name":"Intro"},
            {"startBeat":16,"lengthBeats":-1,"name":"Gone"},
            {"startBeat":20,"lengthBeats":0,"name":"Gone"},
        ]});
        assert_eq!(
            result(&client.tool("set_sections", sections, None)),
            json!([
                {"startBeat":0.0,"lengthBeats":4.0,"name":"Intro","automatic":false},
                {"startBeat":8.0,"lengthBeats":4.0,"name":"Verse","automatic":false},
            ])
        );
    });
}

#[test]
fn f2248_channels_are_saved_whatever_the_track_records() {
    let mut session = project(json!([
        {"type":0,"recordInput":-1}, {"type":1,"name":"Keys"}
    ]));
    let ids: Vec<_> = (0..2).map(|i| session.track_id(i).unwrap()).collect();
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        let call = |name: &str, args| result(&client.tool(name, args, None));
        let read = |name| call(name, json!({"trackId":ids[0]}));
        for (asked, stored) in [(2, 2), (1, 1), (0, 0), (1, 1), (7, 0), (2, 2), (-3, 0)] {
            call(
                "set_input_channels",
                json!({"trackId":ids[0],"channels":asked}),
            );
            assert_eq!(read("get_input_channels"), stored, "{asked}");
            assert_eq!(read("get_record_input"), -1);
        }
        call(
            "set_track_input",
            json!({"trackId":ids[0],"first":5,"width":2}),
        );
        assert_eq!(read("get_input_channels"), -1);
        assert_eq!(read("get_record_input"), -1);
        call("set_record_input", json!({"trackId":ids[0],"source":0}));
        assert_eq!(read("get_input_channels"), -1);

        // An instrument track has no input to choose (EngineRecordingInputs.cpp:108-124).
        for (name, args) in [
            ("set_record_input", json!({"source":-1})),
            ("set_input_channels", json!({"channels":1})),
        ] {
            let mut args = args;
            args["trackId"] = json!(ids[1]);
            assert_eq!(call(name, args), Value::Null);
        }
        let refused = client.tool(
            "set_track_input",
            json!({"trackId":ids[1],"first":1,"width":1}),
            None,
        );
        assert_eq!(refused["result"]["isError"], true);
    });
    let tracks = &session.document().manifest()["tracks"];
    assert_eq!(tracks[0]["inputFirst"], 5);
    assert!(tracks[1]["recordInput"].as_i64().unwrap_or(0) == 0);
}

/// Another track's sound is part of the project. The device input stays behind its own grant.
#[test]
fn f2248_a_bus_can_be_monitored_but_never_leads_to_an_unshared_input() {
    use ndms_mcp::AudioInputView;

    let mut session = project(json!([
        {"type":0,"name":"Listen","recordInput":3,"inputFirst":1,"inputWidth":1},
        {"type":1,"name":"Keys"},
        {"type":0,"name":"Mic","inputFirst":2,"inputWidth":1},
        {"type":0,"name":"Master","recordInput":-1},
    ]));
    let ids: Vec<_> = (0..4).map(|i| session.track_id(i).unwrap()).collect();
    let mut server = McpServer::start(0).unwrap();
    let publish = |server: &mut McpServer, session: &ProjectSession, channels| {
        let stamp = session.stamp();
        server
            .set_audio_input_view(Some(AudioInputView { stamp, channels }))
            .unwrap();
        server.enable_monitor_control(true);
    };
    let set = |client: Client, track: usize, on: bool| {
        let args = json!({"trackId":ids[track],"on":on});
        client.tool("set_track_monitor", args, None)["result"]["isError"].clone()
    };
    let hidden = vec![None, None];
    publish(&mut server, &session, hidden.clone());
    owner(&mut server, &mut session, |client| {
        assert_eq!(set(client, 2, true), true);
        assert_eq!(set(client, 3, true), true);
        assert_eq!(set(client, 0, true), false);
        let read = client.tool("get_track_monitor", json!({"trackId":ids[0]}), None);
        assert_eq!(result(&read), true);
    });
    let device = json!({"trackId":ids[0],"source":0});
    publish(&mut server, &session, hidden);
    owner(&mut server, &mut session, |client| {
        let refused = client.tool("set_record_input", device.clone(), None);
        assert_eq!(refused["result"]["isError"], true, "{refused}");
    });
    assert_eq!(session.document().manifest()["tracks"][0]["recordInput"], 3);
    publish(&mut server, &session, vec![Some("Shared".into()), None]);
    owner(&mut server, &mut session, |client| {
        assert_eq!(
            result(&client.tool("set_record_input", device, None)),
            Value::Null
        );
    });
    publish(&mut server, &session, vec![None, None]);
    owner(&mut server, &mut session, |client| {
        // Stopping needs no input.
        assert_eq!(set(client, 0, false), false);
        let missing = json!({"trackId":MISSING,"on":true});
        assert_eq!(
            result(&client.tool("set_track_monitor", missing, None)),
            Value::Null
        );
    });
}

#[test]
fn f2248_meters_read_zero_without_levels_and_survive_an_edit() {
    use ndms_mcp::{MeterLevels, MeterView};

    let mut session = project(json!([{"type":0},{"type":0}]));
    let ids: Vec<_> = (0..2).map(|i| session.track_id(i).unwrap()).collect();
    let level = MeterLevels {
        peak_l: 0.5,
        peak_r: 0.25,
        rms_l: 0.125,
        rms_r: 0.0625,
    };
    let zero = json!({"peakL":0.0,"peakR":0.0,"rmsL":0.0,"rmsR":0.0});
    let live = json!({"peakL":0.5,"peakR":0.25,"rmsL":0.125,"rmsR":0.0625});
    let mut server = McpServer::start(0).unwrap();
    server
        .set_meter_view(Some(MeterView {
            stamp: session.stamp(),
            master: level,
            tracks: [(ids[0], level)].into(),
        }))
        .unwrap();
    owner(&mut server, &mut session, |client| {
        let meter = |track| result(&client.tool("get_track_meter", json!({"trackId":track}), None));
        assert_eq!(meter(json!(ids[0])), live);
        assert_eq!(meter(json!(ids[1])), zero);
        assert_eq!(meter(json!(MISSING)), zero);
        result(&client.tool(
            "set_track_arm",
            json!({"trackId":ids[0],"armed":true}),
            None,
        ));
        assert_eq!(meter(json!(ids[0])), live);
        assert_eq!(
            result(&client.tool("get_master_meter", json!({}), None)),
            live
        );
    });
    server
        .set_meter_view(Some(MeterView::silent(session.stamp())))
        .unwrap();
    owner(&mut server, &mut session, |client| {
        assert_eq!(
            result(&client.tool("get_master_meter", json!({}), None)),
            zero
        );
    });
}

/// TrackLifecycle.cpp:158-188
#[test]
fn f2198_audio_clips_report_the_beats_they_play() {
    let audio = ndms_media::Audio {
        sample_rate: 48_000,
        frames: vec![[0.25; 2]; 96_000],
    };
    let asset = ndms_project::PreparedAudio::stage(std::sync::Arc::new(audio), 2).unwrap();
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39, "transport": {"bpm":90}, "tracks": [{"type":0}]
        }))
        .unwrap();
    let (document, _) = document.with_prepared_audio_clip(0, asset, 4.0).unwrap();
    let mut manifest = document.manifest().clone();
    let whole = manifest["tracks"][0]["audioClips"][0].clone();
    let with = |fields: Value| {
        let mut clip = whole.clone();
        let fields = fields.as_object().unwrap().clone();
        clip.as_object_mut().unwrap().extend(fields);
        clip
    };
    manifest["tracks"][0]["audioClips"] = json!([
        whole,
        with(json!({"sourceOffsetFrames":24_000,"lengthFrames":48_000})),
        with(json!({"pitchSemitones":12.0})),
        with(json!({"warpEnabled":1,"warpBeats":4.0,"warpPlayStart":1.0,"warpPlayEnd":3.5})),
        with(json!({"loop":{"begin":0.0,"end":1.0,"offset":0.0,"duration":7.0}})),
        with(json!({"sample":"samples/missing.wav"})),
    ]);
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        let clips = rows(client)[0]["clips"].clone();
        let lengths: Vec<_> = clips
            .as_array()
            .unwrap()
            .iter()
            .map(|clip| clip["lengthBeats"].as_f64().unwrap())
            .collect();
        let expected = [3.0, 1.5, 1.5, 2.5, 7.0, 0.0];
        assert_eq!(lengths.len(), expected.len());
        for (length, expected) in lengths.iter().zip(expected) {
            assert!((length - expected).abs() < 1e-9, "{lengths:?}");
        }
    });
}

/// EngineDevices.cpp:768 and 796
#[test]
fn f2204_a_builtin_replaces_a_custom_or_frozen_instrument() {
    let mut session = project(json!([
        {"type":1,"instrument":{"kind":20}},
        {"type":1,"instrument":{"kind":0},"frozenState":"plugin-states/frozen.bin"},
    ]));
    let ids: Vec<_> = (0..2).map(|i| session.track_id(i).unwrap()).collect();
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        for (index, id) in ids.iter().enumerate() {
            let args = json!({"trackId":id,"kind":6});
            assert_eq!(
                result(&client.tool("set_track_instrument", args, None)),
                true
            );
            assert_eq!(rows(client)[index]["instrumentKind"], 6);
        }
    });
    let tracks = &session.document().manifest()["tracks"];
    assert_eq!(tracks[1]["frozenState"], "plugin-states/frozen.bin");
}
