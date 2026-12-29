// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

fn mosaic() -> ProjectSession {
    ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,"tracks":[{"type":1,"instrument":{"kind":17}}]
            }))
            .unwrap(),
    )
}

#[test]
fn mosaic_empty_program_and_zone_options() {
    let mut session = mosaic();
    let device = json!({"track":session.track_id(0).unwrap(),"chain":"instrument"});
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        let read = |options| {
            client.tool(
                "get_device_state",
                json!({"device":device,"options":options}),
                None,
            )
        };
        let full = read(json!({"includeZones":true}));
        let state = result(&full);
        assert_eq!(state["identity"]["profile"], "nota-mosaic");
        let reading = &state["readouts"];
        assert_eq!(reading["groups"], json!([]));
        assert_eq!(reading["zoneList"], json!([]));
        assert_eq!(reading["loading"], "empty");
        assert_eq!(reading["voiceLimit"], 64);
        assert_eq!(reading["perKey"], 2);
        assert_eq!(
            reading["summary"],
            "Empty · drop samples, a folder or an SFZ, or pick a preset"
        );
        assert!(state["parameters"].is_null());
        for options in [json!({}), json!({"includeZones":false})] {
            let brief = result(&read(options));
            assert_eq!(brief["readouts"].get("zoneList"), Some(&Value::Null));
        }
        for options in [
            json!({"includeZones":null}),
            json!({"includeZones":1}),
            json!({"includeZones":true,"path":"unapproved"}),
            json!({"trackId":1}),
        ] {
            let denied = read(options);
            assert_eq!(denied["result"]["isError"], true, "{denied}");
            assert_eq!(recent(&denied), recent(&full));
        }
    });
}

#[test]
fn mosaic_program_reads_only_display_metadata_and_indexes_every_layer() {
    use ndms_project::PreparedAudio;
    use std::sync::Arc;

    let mut session = mosaic();
    let track = session.track_id(0).unwrap();
    let samples = [0.125, -0.25].map(|value| {
        PreparedAudio::stage(
            Arc::new(ndms_media::Audio {
                sample_rate: 48_000,
                frames: vec![[value; 2]; 32_768],
            }),
            1,
        )
        .unwrap()
    });
    let program = "mosaic 1\nname Test%20map\nsource sf2 %2Fprivate-fixture%2Fsound.sf2 1:7\npack test-pack Test\n\
        file bundleSample:1\nfile bundleSample:0\n\
        group name=Main%20layer gain=-2.5 tune=14 rr=2 seq=2\ngroup name=Tail rr=1\ngroup name=Unused\n\
        zone f=1 g=0 root=61 klo=59 khi=65 vlo=0 vhi=80 seq=2 lm=2 gain=-6 tune=25 pan=-0.5\n\
        zone f=0 g=0 root=61 klo=59 khi=65 vlo=81 vhi=127 lm=1\n\
        zone f=1 g=1 root=78 trig=1\n";
    let (preview, _) = session
        .preview_mosaic_program(
            session.stamp(),
            Some(track),
            "Mosaic",
            program,
            samples.into(),
            &[],
        )
        .unwrap();
    session.commit_preview(preview).unwrap();
    let device = json!({"track":track,"chain":"instrument"});
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        let description = result(&client.tool("describe_device", json!({"device":device}), None));
        let profile = &description["profile"];
        assert_eq!(profile["slug"], "nota-mosaic");
        assert_eq!(description["skill"], "nota-mosaic");
        assert_eq!(
            profile["readOptions"],
            json!([{"name":"includeZones","type":"boolean","description":null,"required":false}])
        );
        assert_eq!(description["parameterCount"], 34);
        let read = || {
            result(&client.tool(
                "get_device_state",
                json!({"device":device,"options":{"includeZones":true},"raw":true}),
                None,
            ))
        };
        let before = read();
        assert!(!before.to_string().contains("private-fixture"));
        assert!(!before.to_string().contains("bundleSample"));
        let r = &before["readouts"];
        assert_eq!(r["name"], "Test map");
        assert_eq!(
            r["summary"],
            "Test map · 1 root × 2 velocity layers · rr 2 · release 1 · Poly 64"
        );
        assert_eq!(r["source"], "sf2");
        assert_eq!(r["preset"], "001:007");
        assert_eq!(r["pack"], "test-pack");
        assert_eq!(r["files"], 2);
        assert_eq!(r["ramMb"], 0.2);
        assert_eq!(r["zones"], 3);
        assert_eq!(r["roots"], 1);
        assert_eq!(r["velocityLayers"], 2);
        assert_eq!(r["releaseZones"], 1);
        assert_eq!(
            r["groups"][0],
            json!({"index":0,"name":"Main layer","zones":2,
            "gainDb":-2.5,"tuneCents":14.0,"roundRobin":2,"roundRobinMode":"No repeat","release":false})
        );
        assert_eq!(r["groups"][1]["release"], true);
        assert_eq!(r["groups"][1]["roundRobinMode"], "Random");
        assert_eq!(r["groups"][2]["release"], false);
        assert_eq!(r["groups"][2]["zones"], 0);
        assert_eq!(
            r["zoneList"][0],
            json!({"index":0,"file":"Sample 2","root":"C#4","keys":"B3-F4",
            "velocity":"0-80","group":0,"step":2,"release":false,
            "tuneCents":25.0,"gainDb":-6.0,"pan":-0.5,"loop":"Ping"})
        );
        assert_eq!(r["zoneList"][1]["file"], "Sample 1");
        assert_eq!(r["zoneList"][1]["loop"], "Fwd");
        assert_eq!(r["zoneList"][2]["loop"], "Off");
        let brief = result(&client.tool("get_device_state", json!({"device":device}), None));
        assert_eq!(brief["readouts"]["groups"], r["groups"]);
        assert!(brief["readouts"]["zoneList"].is_null());
        let response = result(&client.tool(
            "set_mosaic_zone",
            json!({
                "trackId":track,"zone":r["zoneList"][2]["index"], "root":"D4", "release":false,
                "loop":"Fwd", "group":r["groups"][0]["index"]
            }),
            None,
        ));
        let after = read();
        assert_eq!(response, "2 roots × 3 velocity layers · rr 2");
        assert_eq!(after["readouts"]["zoneList"][2]["root"], "D4");
        assert_eq!(after["readouts"]["groups"][0]["zones"], 3);
        assert_eq!(after["readouts"]["groups"][1]["release"], false);
        for (action, expected) in [("undo", before), ("redo", after)] {
            assert_eq!(result(&client.tool(action, json!({}), None)), true);
            assert_eq!(read(), expected);
        }
    });
}
