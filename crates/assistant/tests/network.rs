// SPDX-License-Identifier: AGPL-3.0-only

//! Certificates and proxies, against loopback servers with synthetic certificates.

use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use ndms_assistant::{
    ApiKey, AssistantError, Cancellation, ModelAddress, ModelProtocol, ModelServer, Network,
};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject};
use rustls::{ServerConfig, ServerConnection, StreamOwned};

const DEADLINE: Duration = Duration::from_secs(5);
const KEY: &str = "synthetic-key-0001";

fn material(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/tls")
        .join(name)
}

fn network(variables: Vec<(&'static str, OsString)>) -> Network {
    Network::new(move |name| {
        let mut variables = variables.iter();
        let (_, value) = variables.find(|(key, _)| *key == name)?;
        Some(value.clone())
    })
}

fn models(address: &str, network: Network) -> Result<Vec<String>, AssistantError> {
    let protocol = ModelProtocol::OpenAi;
    let address = ModelAddress::parse(address, protocol).unwrap();
    let key = ApiKey::parse(KEY).unwrap();
    let server = ModelServer::new(protocol, address, Some(key), true).unwrap();
    let found = server
        .with_network(network)
        .discover(&Cancellation::default());
    found.map(|models| models.into_iter().map(|model| model.name).collect())
}

fn head(stream: &mut impl Read) -> String {
    let mut reader = BufReader::with_capacity(1, stream);
    let mut head = String::new();
    while reader.read_line(&mut head).is_ok_and(|read| read > 0) && !head.ends_with("\r\n\r\n") {}
    head
}

fn list(stream: &mut (impl Read + Write)) -> String {
    let head = head(stream);
    if !head.is_empty() {
        let body = r#"{"data":[{"id":"small"}]}"#;
        let length = body.len();
        let _ = write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n{body}"
        );
        let _ = stream.flush();
    }
    head
}

/// Answer one request over TLS and return its head, or nothing when the client hung up first.
fn encrypted(stream: TcpStream, certificate: &str) -> String {
    let chain = vec![CertificateDer::from_pem_file(material(certificate)).unwrap()];
    let key = PrivateKeyDer::from_pem_file(material("server.key")).unwrap();
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(chain, key)
        .unwrap();
    let session = ServerConnection::new(Arc::new(config)).unwrap();
    list(&mut StreamOwned::new(session, stream))
}

/// A fake server that handles one connection.
struct Served<T>(SocketAddr, JoinHandle<T>);

impl<T> Served<T> {
    /// What the server saw, once the client is done. If the client never came, this connection
    /// takes its place and says nothing, so the server does not wait forever.
    fn saw(self) -> T {
        drop(TcpStream::connect(self.0));
        self.1.join().unwrap()
    }
}

fn serve<T: Send + 'static>(
    work: impl FnOnce(TcpStream) -> T + Send + 'static,
) -> (SocketAddr, Served<T>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        stream.set_read_timeout(Some(DEADLINE)).unwrap();
        work(stream)
    });
    (address, Served(address, server))
}

/// Ask a TLS server on this computer. The second part is what reached the server.
fn contact(
    certificate: &'static str,
    variables: Vec<(&'static str, OsString)>,
) -> (Result<Vec<String>, AssistantError>, String) {
    let (address, server) = serve(move |stream| encrypted(stream, certificate));
    let found = models(&format!("https://{address}"), network(variables));
    (found, server.saw())
}

#[cfg(target_os = "linux")]
#[test]
fn f2032_a_server_is_trusted_when_the_system_trusts_its_authority() {
    let authority = || OsString::from(material("ca.pem"));
    let (found, request) = contact("server.pem", vec![("SSL_CERT_FILE", authority())]);
    assert_eq!(found.unwrap(), ["small"]);
    assert!(request.contains(&format!("Bearer {KEY}")));

    // A folder counts as OpenSSL reads it, by the names `openssl rehash` gives.
    let folder = tempfile::tempdir().unwrap();
    let variables = || vec![("SSL_CERT_DIR", OsString::from(folder.path()))];
    std::fs::copy(material("ca.pem"), folder.path().join("corporate.pem")).unwrap();
    assert!(contact("server.pem", variables()).0.is_err());
    std::fs::copy(material("ca.pem"), folder.path().join("1a2b3c4d.0")).unwrap();
    assert_eq!(contact("server.pem", variables()).0.unwrap(), ["small"]);
}

#[test]
fn f2032_a_server_without_a_valid_certificate_gets_no_request() {
    let trusted = || vec![("SSL_CERT_FILE", OsString::from(material("ca.pem")))];
    let missing = vec![("SSL_CERT_FILE", OsString::from(material("missing.pem")))];
    for (certificate, variables) in [
        ("server.pem", vec![]),
        ("server.pem", missing),
        ("other-name.pem", trusted()),
        ("expired.pem", trusted()),
    ] {
        let (found, request) = contact(certificate, variables);
        assert!(
            matches!(found, Err(AssistantError::ModelUnavailable)),
            "{certificate}: {found:?}"
        );
        assert_eq!(request, "", "{certificate}");
    }
}

#[test]
fn f2082_an_encrypted_address_never_gets_a_plain_request() {
    let (address, server) = serve(|mut stream| list(&mut stream));
    let secure = ModelAddress::parse(&format!("https://{address}"), ModelProtocol::OpenAi).unwrap();
    let agent = network(vec![]).config(&secure).build().new_agent();
    let request = agent.get(format!("http://{address}/"));
    let answer = request
        .header("Authorization", format!("Bearer {KEY}"))
        .call();
    assert!(matches!(answer, Err(ureq::Error::RequireHttpsOnly(_))));
    assert_eq!(server.saw(), "");
}

/// A proxy that opens one tunnel and plays the server at its other end.
fn tunnel(certificate: Option<&'static str>) -> (SocketAddr, Served<(String, String)>) {
    serve(move |mut stream| {
        let asked = head(&mut stream);
        let _ = write!(stream, "HTTP/1.1 200 Connection established\r\n\r\n");
        let request = match certificate {
            Some(certificate) => encrypted(stream, certificate),
            None => list(&mut stream),
        };
        (asked, request)
    })
}

#[test]
fn f2032_a_proxy_opens_the_way_to_a_server_it_alone_can_find() {
    // No name server knows this host, so only the proxy can have been asked for it.
    let (address, proxy) = tunnel(None);
    let through = format!("http://user:secret@{address}").into();
    let found = models(
        "http://models.example:1234",
        network(vec![("http_proxy", through)]),
    );
    assert_eq!(found.unwrap(), ["small"]);
    let (asked, request) = proxy.saw();
    assert!(asked.starts_with("CONNECT models.example:1234 HTTP/1.1\r\n"));
    // The proxy gets its own password and the server its own key.
    assert!(asked.contains("Proxy-Authorization: Basic dXNlcjpzZWNyZXQ="));
    assert!(!asked.contains(KEY));
    assert!(request.starts_with("GET /v1/models HTTP/1.1\r\n") && request.contains(KEY));
    assert!(!request.contains("dXNlcjpzZWNyZXQ="));
}

#[cfg(target_os = "linux")]
#[test]
fn f2032_the_certificate_check_covers_the_server_behind_a_proxy() {
    for (certificate, trusted) in [("other-name.pem", true), ("server.pem", false)] {
        let (address, proxy) = tunnel(Some(certificate));
        let variables = vec![
            ("https_proxy", address.to_string().into()),
            ("SSL_CERT_FILE", material("ca.pem").into()),
        ];
        let found = models("https://models.example", network(variables));
        let (asked, request) = proxy.saw();
        assert!(asked.starts_with("CONNECT models.example:443 HTTP/1.1\r\n"));
        assert!(!asked.contains(KEY));
        assert_eq!(found.is_ok(), trusted, "{certificate}");
        assert_eq!(request.contains(KEY), trusted, "{certificate}");
    }
}

// Unix routes 0.0.0.0 to this computer, which stands in for a server on another one.
#[cfg(unix)]
#[test]
fn f2032_a_refusing_proxy_is_never_bypassed() {
    let direct = TcpListener::bind("127.0.0.1:0").unwrap();
    direct.set_nonblocking(true).unwrap();
    let (address, proxy) = serve(|mut stream| {
        let asked = head(&mut stream);
        let _ = write!(
            stream,
            "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n"
        );
        asked
    });
    let port = direct.local_addr().unwrap().port();
    let variables = vec![("all_proxy", address.to_string().into())];
    let found = models(&format!("http://0.0.0.0:{port}"), network(variables));
    assert!(matches!(found, Err(AssistantError::ModelUnavailable)));
    assert!(proxy.saw().starts_with("CONNECT 0.0.0.0:"));
    assert_eq!(
        direct.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[test]
fn f2032_a_socks_proxy_works_too() {
    let (address, proxy) = serve(|mut stream| {
        let mut hello = [0; 2];
        stream.read_exact(&mut hello).unwrap();
        stream.read_exact(&mut vec![0; hello[1].into()]).unwrap();
        stream.write_all(&[5, 0]).unwrap();
        let mut wish = [0; 10];
        stream.read_exact(&mut wish).unwrap();
        stream.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).unwrap();
        (wish, list(&mut stream))
    });
    let variables = vec![("ALL_PROXY", format!("socks5://{address}").into())];
    let found = models("http://192.0.2.7:1234", network(variables));
    assert_eq!(found.unwrap(), ["small"]);
    let (wish, request) = proxy.saw();
    assert_eq!(wish, [5, 1, 0, 1, 192, 0, 2, 7, 4, 210]);
    assert!(request.starts_with("GET /v1/models"));
}
