// SPDX-License-Identifier: AGPL-3.0-only

use super::{Client, McpServer, Toolsets, json, result};

#[test]
fn external_toolsets_leave_internal_help_and_bundled_resource_reads_unchanged() {
    let local = Toolsets::default();
    let query = json!({"query":"command palette","limit":3});
    let skill = json!({"id":"gain-staging"});
    let manual = local
        .bundled_reference("search_manual", query.clone())
        .unwrap();
    let reference = local.bundled_reference("get_skill", skill.clone()).unwrap();
    assert!(!manual.as_array().unwrap().is_empty());
    assert_eq!(reference["id"], "gain-staging");

    for (selection, manual_enabled, skill_enabled) in [
        ("core", false, false),
        ("ai", true, false),
        ("skills", false, true),
        ("all", true, true),
    ] {
        let server =
            McpServer::start_with_toolsets(0, Toolsets::parse(selection).unwrap()).unwrap();
        let client = Client(server.local_addr());
        for (name, args, enabled, expected) in [
            ("search_manual", &query, manual_enabled, &manual),
            ("get_skill", &skill, skill_enabled, &reference),
        ] {
            let reply = client.tool(name, args.clone(), None);
            if enabled {
                assert_eq!(&result(&reply), expected, "{selection}/{name}");
            } else {
                assert_eq!(reply["error"]["code"], -32602, "{selection}/{name}");
                assert!(reply.get("result").is_none());
            }
            assert_eq!(
                &local.bundled_reference(name, args.clone()).unwrap(),
                expected,
                "{selection}/{name}"
            );
        }

        let resource = client.request(
            "resources/read",
            json!({"uri":"nota://skills/gain-staging/SKILL.md"}),
        );
        assert_eq!(
            resource["result"]["contents"][0]["text"], reference["text"],
            "{selection}"
        );
    }
}

#[test]
fn batch_calls_respect_the_same_filter_as_direct_calls() {
    use super::{Command, ProjectDocument, ProjectSession, TrackKind, owner, recent};

    let mut session = ProjectSession::new(ProjectDocument::new());
    session
        .apply(
            session.stamp(),
            &[Command::CreateTrack {
                kind: TrackKind::Audio,
                name: "Synthetic audio".into(),
            }],
        )
        .unwrap();
    let mut server = McpServer::start_with_toolsets(0, Toolsets::parse("mixer").unwrap()).unwrap();
    owner(&mut server, &mut session, |client| {
        let overview = client.tool("get_overview", json!({}), None);
        let state = result(&overview);
        let stamp = recent(&overview);
        let track = &state["tracks"][0];
        let rename = json!({"trackId":track["id"],"name":"Forbidden rename"});
        let volume =
            json!({"name":"set_track_volume","arguments":{"trackId":track["id"],"volume":0.25}});
        assert_eq!(
            client.tool("rename_track", rename.clone(), Some(stamp))["error"]["code"],
            -32602
        );
        let batch = json!({"edits":[volume, {"name":"rename_track","arguments":rename}]});
        let denied = client.tool("apply_edits", batch, Some(stamp));
        assert_eq!(denied["result"]["isError"], true);
        assert_eq!(recent(&denied), stamp);
        assert_eq!(result(&client.tool("get_overview", json!({}), None)), state);

        result(&client.tool("apply_edits", json!({"edits":[volume]}), Some(stamp)));
        let updated = result(&client.tool("get_overview", json!({}), None));
        assert_eq!(updated["tracks"][0]["volume"], 0.25);
        assert_eq!(updated["tracks"][0]["name"], track["name"]);
    });
}
