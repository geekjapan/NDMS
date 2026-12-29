// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::{Mutex, mpsc};

use ndms_mcp::{SkillDocument, SkillSource};

use super::*;

fn plugin() -> SkillDocument {
    SkillDocument {
        id: "fixture-plugin".into(),
        version: "2.1.0".into(),
        license: "CC0-1.0".into(),
        text: "---\nname: fixture-plugin\nkind: plugin\nversion: 2.1.0\nauthor: Test\nlicense: CC0-1.0\ndescription: 'Test #2'\ntags: [fixture]\ntargets:\n  plugin: {format: vst3, name: Demo-FX, uid: 'FF', versions: '2.x'}\n---\n# Demo FX\r\nCobaltfixture\r\n".into(),
    }
}

fn resource(client: Client, path: &str) -> Value {
    client.request(
        "resources/read",
        json!({"uri":format!("nota://skills/{path}")}),
    )
}

#[test]
fn f1701_one_publication_drives_tools_and_resources_only_on_its_server() {
    let mut server = McpServer::start(0).unwrap();
    let client = Client(server.local_addr());
    let source = || SkillSource::new(|| vec![plugin()]);
    server.set_skill_source(Some(source()));
    let tool = |name, args| result(&client.tool(name, args, None));
    assert_eq!(
        tool("list_skills", json!({"kind":"plugin"})),
        json!({"plugin":["fixture-plugin"]})
    );
    let doc = tool("get_skill", json!({"id":"fixture-plugin"}));
    assert_eq!(doc["origin"], "installed");
    assert_eq!(doc["version"], "2.1.0");
    assert_eq!(doc["files"], json!(["SKILL.md"]));
    let text = doc["text"].as_str().unwrap();
    assert!(text.starts_with("> Reference material"));
    assert!(text.ends_with("# Demo FX\nCobaltfixture\n"));
    for path in ["fixture-plugin", "fixture-plugin/SKILL.md"] {
        assert_eq!(
            resource(client, path)["result"]["contents"][0]["text"],
            doc["text"]
        );
    }
    assert_eq!(
        resource(client, "fixture-plugin/other.txt")["error"]["code"],
        -32002
    );
    assert_eq!(
        client.tool(
            "get_skill",
            json!({"id":"fixture-plugin","file":"other.txt"}),
            None
        )["result"]["isError"],
        true
    );
    let target = tool(
        "search_skills",
        json!({"pluginId":"vst3-Demo-FX-abc-ff", "tag":"FIXTURE"}),
    );
    assert_eq!(target[0]["origin"], "installed");
    assert_eq!(target[0]["summary"], "Test #2");
    assert_eq!(target[0]["targets"]["plugin"]["versions"], "2.x");
    for id in [
        "vst3-Demo-FX-more-abc-ff",
        "vst3-Demo-FX-123456789-ff",
        "vst3-Demo-FX-xx-ff",
        "vst3-Demo-FX-2-ef",
    ] {
        assert_eq!(tool("search_skills", json!({"pluginId":id})), json!([]));
    }
    assert_eq!(
        tool("search_skills", json!({"query":"Cobaltfixture"}))[0]["id"],
        "fixture-plugin"
    );
    let mut other = McpServer::start_with_toolsets(0, Toolsets::parse("devices").unwrap()).unwrap();
    other.set_skill_source(Some(source()));
    let isolated = Client(other.local_addr());
    assert_eq!(
        resource(isolated, "fixture-plugin")["error"]["code"],
        -32002
    );
    assert_eq!(
        result(&isolated.tool("list_skills", json!({"kind":"plugin"}), None)),
        json!({})
    );
    assert_eq!(
        Toolsets::default()
            .bundled_reference("list_skills", json!({"kind":"plugin"}))
            .unwrap(),
        json!({})
    );
    server.set_skill_source(None);
    assert_eq!(resource(client, "fixture-plugin")["error"]["code"], -32002);
    assert_eq!(
        tool("search_skills", json!({"query":"Cobaltfixture"})),
        json!([])
    );
}

#[test]
fn f1701_withdrawing_publication_discards_pending_read_without_blocking_ping() {
    let mut server = McpServer::start(0).unwrap();
    let client = Client(server.local_addr());
    let (started, wait) = mpsc::sync_channel(1);
    let (release, pending) = mpsc::sync_channel(1);
    let pending = Mutex::new(pending);
    server.set_skill_source(Some(SkillSource::new(move || {
        started.send(()).unwrap();
        pending.lock().unwrap().recv_timeout(TIMEOUT).unwrap();
        vec![plugin()]
    })));
    let request = thread::spawn(move || resource(client, "fixture-plugin"));
    wait.recv_timeout(TIMEOUT).unwrap();
    assert_eq!(client.request("ping", json!({}))["result"], json!({}));
    server.set_skill_source(None);
    release.send(()).unwrap();
    let reply = request.join().unwrap();
    assert_eq!(reply["error"]["code"], -32000);
    assert!(!reply.to_string().contains("Cobaltfixture"));
}
