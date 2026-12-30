// SPDX-License-Identifier: AGPL-3.0-only

//! GitHub behind a proxy the environment names, as .NET's HttpClient finds it for Nota
//! (GitHubThemeRegistry.cs:25). What is sent goes to a made-up name, so that a mistake here
//! cannot reach GitHub.

use super::*;
use ndms_network::Network;
use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream},
};

const LOGIN: &str = "https://github.com/login/device/code";
const API: &str = "https://api.github.com/user";

/// The proxy each address of GitHub is reached through. This sends nothing.
fn ways(variables: &'static [(&str, &str)]) -> [Option<String>; 2] {
    let network = Network::new(move |name| {
        let mut variables = variables.iter();
        let (_, value) = variables.find(|(key, _)| *key == name)?;
        Some(value.into())
    });
    [LOGIN, API].map(|address| {
        let config = ureq::Agent::config_builder()
            .https_only(true)
            .max_redirects(0)
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(25)));
        let agent = network.agent(address, config);
        let config = agent.config();
        assert!(config.https_only());
        assert_eq!(config.max_redirects(), 0);
        let proxy = config.proxy()?;
        Some(format!("{}:{}", proxy.host(), proxy.port()))
    })
}

#[test]
fn f2082_github_is_reached_through_the_proxy_the_system_names() {
    let proxy = || Some("proxy.example:3128".to_owned());
    assert_eq!(ways(&[]), [None, None]);
    assert_eq!(
        ways(&[("https_proxy", "http://user:secret@proxy.example:3128")]),
        [proxy(), proxy()]
    );
    assert_eq!(
        ways(&[("ALL_PROXY", "proxy.example:3128")]),
        [proxy(), proxy()]
    );
    // One for plain HTTP is not for GitHub, and `no_proxy` counts for each host.
    assert_eq!(ways(&[("http_proxy", "proxy.example:3128")]), [None, None]);
    assert_eq!(
        ways(&[
            ("https_proxy", "proxy.example:3128"),
            ("no_proxy", "api.github.com")
        ]),
        [proxy(), None]
    );
}

#[test]
fn f2082_the_proxy_sees_an_encrypted_tunnel_and_never_the_token() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let proxy = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let limit = Some(Duration::from_secs(5));
        stream.set_read_timeout(limit).unwrap();
        let mut asked = Vec::new();
        while !asked.ends_with(b"\r\n\r\n") {
            let mut byte = [0];
            stream.read_exact(&mut byte).unwrap();
            asked.push(byte[0]);
        }
        write!(stream, "HTTP/1.1 200 Connection established\r\n\r\n").unwrap();
        let mut sent = vec![0; 4096];
        let length = stream.read(&mut sent).unwrap();
        sent.truncate(length);
        (String::from_utf8(asked).unwrap(), sent)
    });
    let web = Network::new(move |name| {
        (name == "https_proxy").then(|| format!("http://user:secret@{address}").into())
    });
    let request = Request::get("https://api.github.example/user")
        .header("authorization", format!("Bearer {DUMMY}"))
        .body(Vec::new())
        .unwrap();
    assert_eq!(web.send(request).err(), Some(Error::Failed));

    // Takes the client's place if it never came, so that the proxy does not wait forever.
    drop(TcpStream::connect(address));
    let (asked, sent) = proxy.join().unwrap();
    assert!(asked.starts_with("CONNECT api.github.example:443 HTTP/1.1\r\n"));
    assert!(asked.contains("Proxy-Authorization: Basic dXNlcjpzZWNyZXQ="));
    assert!(!asked.contains(DUMMY));
    // A TLS handshake.
    assert_eq!(sent[..2], [0x16, 0x03]);
    let token = DUMMY.as_bytes();
    assert!(!sent.windows(token.len()).any(|part| part == token));
}
