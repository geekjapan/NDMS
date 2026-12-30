// SPDX-License-Identifier: AGPL-3.0-only
// Expected values are Nota's TwinTools.cs with Twin::pluginParamText (TwinParams.cpp:275).

use super::*;

fn call(client: Client, name: &str, args: Value) -> Value {
    result(&client.tool(name, args, None))
}

fn state(client: Client, track: &Value, part: &str) -> Value {
    let args = json!({"device":{"track":track,"chain":"instrument"},"options":{"part":part}});
    call(client, "get_device_state", args)["readouts"].clone()
}

/// Set a parameter by its id on the whole patch.
fn raw(client: Client, track: &Value, id: &str, value: f64) {
    let args =
        json!({"device":{"track":track,"chain":"instrument"},"raw":[{"id":id,"value":value}]});
    call(client, "set_device_params", args);
}

#[test]
fn f2204_twin_state_shows_each_side_as_the_card_does_and_names_the_layout() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    let mut server = McpServer::start(0).unwrap();
    server.poll(&mut session);
    owner(&mut server, &mut session, |client| {
        let track = call(client, "add_instrument_track", json!({"kind":18}));
        for (id, value) in [
            ("lo.a.ldcut", 0.254),
            ("lo.b.ldcut", 1.0),
            ("lo.a.ldslope", 0.0),
            ("lo.b.ldslope", 1.0),
            ("lo.a.sync", 1.0),
        ] {
            raw(client, &track, id, value);
        }
        let lower = state(client, &track, "lo");
        let row = |id: &str| {
            let rows = lower["sound"].as_array().unwrap();
            let row = rows.iter().find(|row| row["id"] == id).unwrap();
            [&row["a"], &row["b"]].map(|text| text.as_str().unwrap().to_owned())
        };
        assert_eq!(row("ldcut"), ["25%", "100%"]);
        // A stepped control shows its step, counted from 1.
        assert_eq!(row("sync")[0], "2");
        assert_eq!(row("ldslope")[0], "1");
        let summary = |part| {
            state(client, &track, part)["summary"]
                .as_str()
                .unwrap()
                .to_owned()
        };
        assert!(
            summary("lo").starts_with("Nota Twin · Single · Lower: "),
            "{}",
            summary("lo")
        );
        raw(client, &track, "mode", 0.5);
        raw(client, &track, "share", 0.5);
        assert!(
            summary("lo").starts_with("Nota Twin · Layer 6 + 6 · Lower: "),
            "{}",
            summary("lo")
        );
        raw(client, &track, "mode", 1.0);
        raw(client, &track, "splitkey", 60. / 127.);
        assert!(
            summary("up").starts_with("Nota Twin · Split at C4 6 + 6 · Upper: "),
            "{}",
            summary("up")
        );
    });
}

#[test]
fn f2204_twin_morph_side_keeps_the_values_it_understood() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    let mut server = McpServer::start(0).unwrap();
    server.poll(&mut session);
    owner(&mut server, &mut session, |client| {
        let track = call(client, "add_instrument_track", json!({"kind":18}));
        let set = |values: &str| {
            call(
                client,
                "set_twin_morph_side",
                json!({"trackId":track,"side":" B ","values":values}),
            )
        };
        let shown = |id: &str| {
            let sound = state(client, &track, "lo")["sound"].clone();
            let rows = sound.as_array().unwrap().clone();
            rows.into_iter().find(|row| row["id"] == id).unwrap()["b"].clone()
        };
        assert_eq!(
            set("ldcut=0.6, sync=1; ldres = 7"),
            "side B: ldcut=60%, sync=2, ldres=100%"
        );
        assert_eq!(
            set("ldcut=.25, missing=1, ldres, mmcut=loud, mmres=.5"),
            "error: unknown or malformed: missing, ldres, mmcut=loud (set ldcut=25%, mmres=50%)"
        );
        assert_eq!([shown("ldcut"), shown("mmres")], ["25%", "50%"]);
        // The last value of a repeated control stays.
        assert_eq!(set("ldcut=.5, ldcut=.75"), "side B: ldcut=50%, ldcut=75%");
        assert_eq!(shown("ldcut"), "75%");
        let before = client.tool("get_overview", json!({}), None);
        assert_eq!(set("missing=1"), "error: unknown or malformed: missing");
        assert_eq!(set(""), "side B: ");
        let after = client.tool("get_overview", json!({}), None);
        assert_eq!(recent(&before), recent(&after));
        // One undo step for the values of one call.
        assert_eq!(call(client, "undo", json!({})), true);
        assert_eq!(shown("ldcut"), "25%");
        assert_eq!(call(client, "undo", json!({})), true);
        assert_eq!([shown("ldcut"), shown("sync")], ["60%", "2"]);
    });
}

#[test]
fn f2204_twin_pattern_to_clip_answers_minus_one_when_no_clip_can_follow_it() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    let mut server = McpServer::start(0).unwrap();
    server.poll(&mut session);
    owner(&mut server, &mut session, |client| {
        let twin = call(client, "add_instrument_track", json!({"kind":18}));
        let volt = call(client, "add_instrument_track", json!({"kind":6}));
        let convert = |track: &Value, pattern: i32| {
            call(
                client,
                "twin_pattern_to_clip",
                json!({"trackId":track,"pattern":pattern}),
            )
        };
        assert_eq!(
            call(
                client,
                "set_twin_pattern",
                json!({"trackId":twin,"rows":"C4 | . | E4"})
            ),
            "pattern 1: 3 steps"
        );
        // Layer with the sequencer on one part plays differently from a clip.
        raw(client, &twin, "mode", 0.5);
        let before = client.tool("get_overview", json!({}), None);
        for (track, pattern) in [
            (&volt, 1),
            (&json!(9_999_999), 1),
            (&twin, 0),
            (&twin, 9),
            (&twin, 1),
        ] {
            assert_eq!(convert(track, pattern), -1, "{track} {pattern}");
        }
        let after = client.tool("get_overview", json!({}), None);
        assert_eq!(recent(&before), recent(&after));
        raw(client, &twin, "mode", 0.0);
        assert_eq!(convert(&twin, 1), 0);
    });
}
