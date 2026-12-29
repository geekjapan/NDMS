// SPDX-License-Identifier: AGPL-3.0-only

//! A server behind a proxy the environment names, as .NET's HttpClient finds it for Nota
//! (ModelServerHttp.cs:33).

use ndms_assistant::Network;

use super::*;

const SERVER: &str = "http://models.example:1234";

fn use_proxy(f: &mut Fixture, proxy: Option<String>) {
    let network = Network::new(move |name| {
        let proxy = proxy.as_ref().filter(|_| name == "http_proxy")?;
        Some(proxy.into())
    });
    f.panel.local.link.use_network(network);
}

/// Open the tunnel the client asks for and hand over what it then sends to the server.
fn tunnel(listener: &TcpListener) -> (TcpStream, Request) {
    let mut stream = accept_request(listener);
    let mut asked = Vec::new();
    while !asked.ends_with(b"\r\n\r\n") {
        let mut byte = [0];
        stream.read_exact(&mut byte).unwrap();
        asked.push(byte[0]);
    }
    let asked = String::from_utf8(asked).unwrap();
    assert!(asked.starts_with("CONNECT models.example:1234 "), "{asked}");
    assert!(!asked.contains(KEY));
    write!(stream, "HTTP/1.1 200 Connection established\r\n\r\n").unwrap();
    read(stream)
}

#[test]
fn f2032_a_proxy_is_shown_and_needs_its_own_permission() {
    let root = tempfile::tempdir().unwrap();
    let listener = listen();
    let proxy = format!("http://{}", listener.local_addr().unwrap());
    let named = proxy.replace("http://", "http://user:secret@");
    let through = format!("{SERVER} through the proxy {proxy}");

    // The user allowed the direct way at an earlier start.
    let mut f = open(Some(root.path()), &Arc::default(), Mode::Ask);
    f.panel.local.address = SERVER.into();
    f.panel.local.name = "small".into();
    f.click("Connect");
    assert!(f.shows(&format!("Allow {SERVER}?")));
    f.click("Allow this server");
    f.click("Disconnect");
    drop(f);

    let mut f = open(Some(root.path()), &Arc::default(), Mode::Ask);
    use_proxy(&mut f, Some(named.clone()));
    f.click("Connect");
    assert!(!f.panel.local.enabled());
    assert!(f.shows(&format!("Allow {through}?")));
    assert!(f.shows_part(&format!("Requests go through the proxy {proxy}")));
    assert!(!f.shows_part("secret"));
    assert_no_request(&listener);
    f.click("Allow this server");
    f.wait_for("Disconnect");
    f.panel.local.question = "How do I change the tempo?".into();
    assert!(f.shows(&format!("Send shares this message with {through}")));
    assert_no_request(&listener);
    f.click("Send request");
    let (stream, request) = tunnel(&listener);
    assert_eq!(request.line, "POST /v1/chat/completions HTTP/1.1");
    reply(stream, json!({"content":"Drag it."}));
    f.wait_for("Drag it.");
    f.wait_for_model_idle();
    let allowed = json!([SERVER, format!("{SERVER} via {proxy}")]);
    assert_eq!(saved(root.path())["allowed"], allowed);
    assert!(!saved(root.path()).to_string().contains("secret"));

    // Another proxy is another way, and taking the permission back covers them all.
    f.click("Disconnect");
    use_proxy(&mut f, Some("http://other.example:1".into()));
    f.click("Connect");
    assert!(f.shows(&format!(
        "Allow {SERVER} through the proxy http://other.example:1?"
    )));
    f.click("Do not allow");
    use_proxy(&mut f, Some(named));
    f.click("Stop allowing this server");
    assert_eq!(saved(root.path())["allowed"], json!([]));
    assert_no_request(&listener);
}

#[test]
fn f2032_a_server_on_this_computer_is_reached_without_the_proxy() {
    let (mut f, listener) = connected(Mode::Ask);
    let proxy = listen();
    use_proxy(
        &mut f,
        Some(format!("http://{}", proxy.local_addr().unwrap())),
    );
    f.click("Disconnect");
    f.click("Connect");
    f.panel.local.question = "How do I change the tempo?".into();
    assert!(!f.shows_part("through the proxy"));
    f.click("Send request");
    let (stream, _) = accept(&listener);
    reply(stream, json!({"content":"Drag it."}));
    f.wait_for("Drag it.");
    assert_no_request(&proxy);
}
