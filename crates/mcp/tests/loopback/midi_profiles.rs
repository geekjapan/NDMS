// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

fn project(effects: Value) -> ProjectSession {
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39, "transport":{"bpm":100},
            "tracks":[{"type":1,"instrument":{"kind":0},"midiEffects":effects}]
        }))
        .unwrap();
    ProjectSession::new(document)
}

struct Midi {
    client: Client,
    device: Value,
}

impl Midi {
    fn call(&self, name: &str, mut args: Value) -> Value {
        args["device"] = self.device.clone();
        self.client.tool(name, args, None)
    }

    fn state(&self) -> Value {
        result(&self.call("get_device_state", json!({"raw":true})))
    }

    fn edit(&self, args: Value) -> Value {
        let reply = result(&self.call("set_device_params", args));
        assert!(reply["parameters"].is_null());
        let after = self.state();
        assert_eq!(reply["readouts"], after["readouts"]);
        after
    }

    fn rejects(&self, args: Value) {
        let before = self.call("get_device_state", json!({"raw":true}));
        let reply = self.call("set_device_params", args);
        assert_eq!(reply["result"]["isError"], true, "{reply}");
        assert_eq!(recent(&reply), recent(&before));
        assert_eq!(self.state(), result(&before));
    }

    fn undo_redo(&self, before: &Value, after: &Value) {
        for (name, expected) in [("undo", before), ("redo", after)] {
            assert_eq!(result(&self.client.tool(name, json!({}), None)), true);
            assert_eq!(&self.state(), expected);
        }
    }
}

fn exercise(kind: i32, scenario: impl FnOnce(Midi) + Send) -> ProjectSession {
    let mut session = project(json!([{"kind": kind}]));
    let track = session.track_id(0).unwrap();
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        scenario(Midi {
            client,
            device: json!({"track":track,"chain":"midi"}),
        })
    });
    session
}

fn raw(state: &Value, index: usize) -> f32 {
    state["parameters"][index]["value"].as_f64().unwrap() as f32
}

#[test]
fn midi_catalog_and_chain_edits_keep_the_original_names() {
    let mut session = project(json!([]));
    let track = session.track_id(0).unwrap();
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        let names = result(&client.tool("list_midi_fx_kinds", json!({}), None));
        for (i, name) in [
            "Nota Arp",
            "Nota Chord",
            "Nota Scale",
            "Nota Length",
            "Nota Velocity",
            "Nota Random",
        ]
        .iter()
        .enumerate()
        {
            assert_eq!(names[i], json!({"kind":i,"name":name}));
            assert_eq!(
                result(&client.tool("add_midi_fx", json!({"trackId":track,"kind":i}), None)),
                i
            );
        }
        let list = || result(&client.tool("list_midi_fx", json!({"trackId":track}), None));
        let chain = list();
        for i in 0..6 {
            assert_eq!(
                chain[i],
                json!({"kind":i,"name":names[i]["name"],"index":i,"bypassed":false})
            );
        }
        result(&client.tool(
            "set_midi_fx_bypass",
            json!({"trackId":track,"index":3,"bypassed":true}),
            None,
        ));
        assert_eq!(list()[3]["bypassed"], true);
        result(&client.tool("remove_midi_fx", json!({"trackId":track,"index":3}), None));
        assert_eq!(list()[3]["name"], "Nota Velocity");
        for _ in 0..2 {
            result(&client.tool("undo", json!({}), None));
        }
        assert_eq!(list(), chain);
    });
}

#[test]
fn velocity_units_curve_and_raw_edits_share_one_history_entry() {
    exercise(4, |fx| {
        let before = fx.state();
        let changed = fx.edit(
            json!({"values":{"drive":2.349,"fixedValue":127,"outLow":100,"outHigh":80,
            "randomAmount":12.5,"randomOn":false,"randomDirection":"DOWN","view":"s"},
            "raw":[{"index":0,"value":1.75}]}),
        );
        assert_eq!(changed["identity"]["profile"], "nota-velocity");
        assert_eq!(
            changed["readouts"],
            json!({"mode":"fixed","drive":1.75,"fixedValue":127,
            "outLow":79,"outHigh":80,"randomOn":false,"randomAmount":12,"randomDirection":"down",
            "view":"S","curve":[80,80,80,80,80,80,80,80,80],"lastNotes":[],"notesShaped":0})
        );
        assert_eq!(raw(&changed, 2), 79.0 / 127.);
        assert_eq!(raw(&changed, 3), 12.0 / 64.);
        fx.undo_redo(&before, &changed);
        let next = fx.edit(json!({"values":{"mode":"compand","fixedValue":1,"drive":2.349,"randomAmount":80,"outLow":127}}));
        assert_eq!(next["readouts"]["mode"], "compand");
        assert_eq!(next["readouts"]["randomOn"], true);
        assert_eq!(raw(&next, 0), 2.35);
        assert_eq!(raw(&next, 1), 1.0 / 127.);
        assert_eq!(raw(&next, 3), 1.);
        assert_eq!(next["readouts"]["outLow"], 126);
        assert_eq!(next["readouts"]["outHigh"], 127);
        for bad in [
            json!({"values":{"fixedValue":42,"mode":"missing"}}),
            json!({"values":{"fixedValue":42.5}}),
            json!({"values":{"drive":1e90,"typo":1}}),
            json!({"values":{"drive":2},"raw":[{"index":1,"value":2}]}),
            json!({"part":"slot","partIndex":2,"values":{"on":true}}),
        ] {
            fx.rejects(bad);
        }
    });
}
