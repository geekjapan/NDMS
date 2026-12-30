// SPDX-License-Identifier: AGPL-3.0-only
// Nota ea4778c2 runs every tool on its UI thread (McpAppServices.cs InvokeAsync), so an edit that
// the owner makes first never refuses a request.

use super::*;
use ndms_mcp::{HostOutcome, HostRequest};
use ndms_session::{Command, TrackKind};

/// A call whose head has reached the server. Its body follows with `finish`.
struct Late {
    stream: TcpStream,
    body: String,
}

impl Late {
    fn new(server: &McpServer, params: Value) -> Self {
        let body = json!({"jsonrpc":"2.0","id":17,"method":"tools/call","params":params});
        let body = body.to_string();
        let address = server.local_addr();
        let mut stream = TcpStream::connect_timeout(&address, TIMEOUT).unwrap();
        stream.set_read_timeout(Some(TIMEOUT)).unwrap();
        write!(
            stream,
            "POST / HTTP/1.1\r\nHost: {address}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nExpect: 100-continue\r\n\r\n",
            body.len()
        )
        .unwrap();
        let mut accepted = [0; b"HTTP/1.1 100 Continue\r\n\r\n".len()];
        stream.read_exact(&mut accepted).unwrap();
        assert_eq!(&accepted, b"HTTP/1.1 100 Continue\r\n\r\n");
        Self { stream, body }
    }

    fn send(&mut self) {
        self.stream.write_all(self.body.as_bytes()).unwrap();
    }

    fn reply(mut self) -> Value {
        let mut reply = String::new();
        self.stream.read_to_string(&mut reply).unwrap();
        serde_json::from_str(reply.split_once("\r\n\r\n").unwrap().1).unwrap()
    }
}

fn add_track(session: &mut ProjectSession, name: &str) {
    session
        .apply(
            session.stamp(),
            &[Command::CreateTrack {
                kind: TrackKind::Audio,
                name: name.into(),
            }],
        )
        .unwrap();
}

#[test]
fn an_owner_edit_refuses_only_calls_that_name_the_older_revision() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    let mut server = McpServer::start(0).unwrap();
    server.poll(&mut session);
    let seen = json!(session.stamp());
    let tempo = |bpm| json!({"name":"set_tempo","arguments":{"bpm":bpm}});
    let mut plain = Late::new(&server, tempo(165));
    let mut dated = tempo(90);
    dated["_meta"] = json!({"ndms.dev/expectedStamp":seen});
    let mut dated = Late::new(&server, dated);

    add_track(&mut session, "Owner edit");
    let [plain, dated] = owner(&mut server, &mut session, |_| {
        plain.send();
        let plain = plain.reply();
        dated.send();
        [plain, dated.reply()]
    });
    assert_eq!(plain["result"]["isError"], false, "{plain}");
    assert_eq!(dated["result"]["isError"], true, "{dated}");
    assert!(dated.to_string().contains("Stale"));
    let manifest = session.document().manifest();
    assert_eq!(manifest["transport"]["bpm"], 165.0);
    assert_eq!(manifest["tracks"][0]["name"], "Owner edit");
    session.undo(session.stamp()).unwrap();
    let manifest = session.document().manifest();
    assert_eq!(manifest["transport"]["bpm"], 120.0);
    assert_eq!(manifest["tracks"][0]["name"], "Owner edit");
}

fn review(server: &mut McpServer, session: &mut ProjectSession, call: &mut Late) -> HostRequest {
    call.send();
    let mut review = None;
    let deadline = Instant::now() + TIMEOUT;
    while review.is_none() && Instant::now() < deadline {
        server.poll_with_host_requests(
            session,
            TransportView::default(),
            |_, _| unreachable!(),
            |_, _| unreachable!(),
            |_, request| review = Some(request),
        );
        thread::sleep(Duration::from_millis(1));
    }
    review.expect("the call was refused before its review")
}

#[test]
fn a_review_belongs_to_the_revision_that_the_owner_sees() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    let mut server = McpServer::start(0).unwrap();
    server.set_export_requests_enabled(true);
    server.poll(&mut session);
    let export = json!({"name":"export_master","arguments":{"path":"Mix.wav","totalBeats":1}});
    let exported = || {
        Ok(HostOutcome::ExportedMaster {
            receipt: "accepted".into(),
        })
    };

    let mut call = Late::new(&server, export.clone());
    add_track(&mut session, "Before the review");
    let request = review(&mut server, &mut session, &mut call);
    assert!(!request.is_cancelled());
    // After three seconds the server compares a waiting review with the owner's revision.
    let until = Instant::now() + Duration::from_millis(3300);
    while Instant::now() < until {
        server.poll(&mut session);
        thread::sleep(Duration::from_millis(5));
    }
    assert!(!request.is_cancelled());
    request.finish(exported(), session.stamp());
    let reply = call.reply();
    assert_eq!(reply["result"]["isError"], false, "{reply}");
    assert!(reply.to_string().contains("accepted"));

    // What the owner has not seen in the review is never approved with it.
    let mut call = Late::new(&server, export);
    let request = review(&mut server, &mut session, &mut call);
    add_track(&mut session, "During the review");
    server.poll(&mut session);
    assert!(request.is_cancelled());
    request.finish(exported(), session.stamp());
    let reply = call.reply();
    assert_eq!(reply["result"]["isError"], true, "{reply}");
    assert!(!reply.to_string().contains("accepted"));
}
