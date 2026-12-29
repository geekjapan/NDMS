// SPDX-License-Identifier: AGPL-3.0-only

use super::{
    Client, McpServer, ProjectDocument, ProjectSession, Value, json, owner, recent, result,
};

fn with_instrument(kind: i32, scenario: impl FnOnce(Client, Value) + Send) {
    let document = ProjectDocument::new()
        .with_manifest(json!({"formatVersion":39,"tracks":[{"type":1,"instrument":{"kind":kind}}]}))
        .unwrap();
    let mut session = ProjectSession::new(document);
    let device = json!({"track":session.track_id(0).unwrap(),"chain":"instrument","index":-1});
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| scenario(client, device));
}

fn describe(client: Client, device: &Value, slug: &str) -> Value {
    let desc = result(&client.tool("describe_device", json!({"device":device,"limit":1}), None));
    assert_eq!(desc["identity"]["name"], slug);
    assert_eq!(desc["identity"]["profile"], slug);
    assert_eq!(desc["identity"]["profileVersion"], 1);
    assert_eq!(desc["skill"], slug);
    assert_eq!(
        result(&client.tool("get_skill", json!({"id":slug}), None))["id"],
        slug
    );
    assert_eq!(desc["profile"]["slug"], slug);
    assert_eq!(desc["profile"]["version"], 1);
    desc["profile"].clone()
}

#[test]
fn f2204_physical_reports_the_patch_without_inventing_measured_partials() {
    with_instrument(2, |client, device| {
        let read = || client.tool("get_device_state", json!({"device":device}), None);
        let original = read();
        let state = result(&original);
        let r = &state["readouts"];
        assert_eq!(
            r["summary"],
            "Poly 8 · mallet 85 % (stiff 45 %, contact 2.3 ms) → res 1 marimba ring 849 ms · tune 0 st 0 c · note off 569 ms · vol 80 %"
        );
        assert_eq!(r["res1Type"], "Marimba");
        assert_eq!(r["res2Type"], "Beam");
        assert_eq!(r["res2On"], false);
        assert_eq!(r["structure"], "1+2 parallel");
        assert_eq!(r["maxVoices"], 8);
        assert_eq!(r["activeVoices"], 0);
        assert_eq!(r["lastNoteHz"], 0.0);
        assert_eq!(r["outputPeakDb"], -120.0);
        assert_eq!(r["res1"], json!([]));
        assert_eq!(r["res2"], json!([]));
        let profile = describe(client, &device, "nota-physical");
        assert_eq!(profile["readouts"].as_array().unwrap().len(), 15);
        assert_eq!(profile["values"], json!([]));
        assert!(profile["setGuide"].is_null());
        let bad = client.tool(
            "set_device_params",
            json!({"device":device,"values":{"mono":true}}),
            None,
        );
        assert_eq!(bad["result"]["isError"], true);
        assert_eq!(recent(&bad), recent(&original));
        let edited=result(&client.tool("set_device_params",json!({"device":device,"raw":[
            {"id":"malletvol","value":0},{"id":"r2on","value":1},{"id":"r2type","value":1},
            {"id":"structure","value":0},{"id":"r2tune","value":0.25},{"id":"tune","value":0.75},
            {"id":"fine","value":0.625},{"id":"mono","value":1},{"id":"resmix","value":0.25}
        ]}),Some(recent(&original))));
        assert_eq!(
            edited["readouts"]["summary"],
            "Mono · no exciter (silent) → res 1 marimba ring 849 ms → res 2 pipe ring 849 ms -12.0 st (mix 100/50) · tune +12 st +25 c · note off 569 ms · vol 80 %"
        );
        assert_eq!(edited["readouts"]["maxVoices"], 8);
        assert_eq!(edited["readouts"]["mono"], true);
        assert_eq!(edited["readouts"]["structure"], "1>2 serial");
        assert_eq!(result(&read())["readouts"], edited["readouts"]);
        result(&client.tool("undo", json!({}), None));
        assert_eq!(result(&read()), state);
        result(&client.tool("redo", json!({}), None));
        assert_eq!(result(&read())["readouts"], edited["readouts"]);
    });
}

#[test]
fn f2204_twin_counts_sounding_voices_independently_of_the_limit_and_part() {
    with_instrument(18, |client, device| {
        for part in ["lo", "up"] {
            let state = result(&client.tool(
                "get_device_state",
                json!({"device":device,"options":{"part":part}}),
                None,
            ));
            assert_eq!(state["readouts"]["activeVoices"], 0);
            assert_eq!(state["readouts"]["voices"], 12);
        }
        let state = result(&client.tool(
            "set_device_params",
            json!({"device":device,"raw":[{"id":"voices","value":0.25}]}),
            None,
        ));
        assert_eq!(state["readouts"]["voices"], 6);
        assert_eq!(state["readouts"]["activeVoices"], 0);
        let check = result(&client.tool(
            "get_device_state",
            json!({"device":device,"raw":true}),
            None,
        ));
        assert_eq!(check, state);
        let profile = describe(client, &device, "nota-twin");
        assert_eq!(profile["readOptions"][0]["name"], "part");
        assert_eq!(
            profile["readouts"][4],
            json!({"name":"activeVoices","type":"integer"})
        );
    });
}

#[test]
fn f2204_pendulum_without_scope_matches_the_empty_managed_snapshot() {
    with_instrument(8, |client, device| {
        let profile = describe(client, &device, "nota-pendulum");
        assert_eq!(profile["readouts"].as_array().unwrap().len(), 13);
        let state = result(&client.tool("get_device_state", json!({"device":device}), None));
        assert!(state["parameters"].is_null());
        let r = &state["readouts"];
        assert_eq!(
            r["summary"],
            "4 balls · sync 1/2 · pendulum · rate +44 % · spread 25 % · sort up · quantize 1/16 → keys warm · bright 40 % · env 3 ms / 109 ms / 148 ms, note 195 ms · detune 4 c · pan 35 % · humanize 20 % · vol 80 %"
        );
        assert_eq!(r["live"], false);
        assert_eq!(r["activeVoices"], 0);
        assert_eq!(r["maxVoices"], 24);
        assert_eq!(r["heldChord"], json!([]));
        assert_eq!(r["lastNote"], "—");
        assert_eq!(r["balls"].as_array().unwrap().len(), 4);
        assert_eq!(
            r["balls"][0],
            json!({"index":0,"phase":0.,"position":0.,"direction":"still","note":"C-1","secondsToWall":0.,"ratePercent":0.,"justFired":true})
        );
        assert_eq!(r["barNotes"].as_array().unwrap().len(), 16);
        assert_eq!(
            r["barNotes"][15],
            json!({"step":15,"note":"C-1","bar":"this"})
        );
    });
}

#[test]
fn f2204_pendulum_reset_is_momentary_and_does_not_displace_undo_or_redo() {
    with_instrument(8, |client, device| {
        let read = || {
            client.tool(
                "get_device_state",
                json!({"device":device,"raw":true}),
                None,
            )
        };
        let before = read();
        let edit = client.tool(
            "set_device_params",
            json!({"device":device,"raw":[{"id":"hold","value":1},{"id":"reset","value":1}]}),
            Some(recent(&before)),
        );
        let edited = result(&edit);
        assert_eq!(edited["parameters"][25]["value"], 0.);
        assert_eq!(edited["parameters"][21]["value"], 1.);
        result(&client.tool("undo", json!({}), None));
        for _ in 0..2 {
            let now = read();
            let reset = client.tool(
                "set_device_params",
                json!({"device":device,"raw":[{"index":25,"value":1}]}),
                Some(recent(&now)),
            );
            assert_eq!(result(&reset), result(&before));
            assert_eq!(recent(&reset), recent(&now));
        }
        result(&client.tool("redo", json!({}), None));
        assert_eq!(result(&read()), edited);
    });
}
