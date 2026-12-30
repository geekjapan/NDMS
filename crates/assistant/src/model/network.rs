// SPDX-License-Identifier: AGPL-3.0-only

//! The way to a server on another computer: the proxy the environment names and the certificate
//! authorities this system trusts. Nota gets both from .NET's `HttpClient`
//! (ModelServerHttp.cs:33, GitHubThemeRegistry.cs:25).

use std::ffi::OsString;
use std::sync::Arc;

use ureq::config::ConfigBuilder;
use ureq::tls::{RootCerts, TlsConfig};
use ureq::typestate::AgentScope;

use super::ModelAddress;

type Lookup = dyn Fn(&str) -> Option<OsString> + Send + Sync;

/// The environment variables that name a proxy and certificates.
#[derive(Clone)]
pub struct Network(Arc<Lookup>);

impl Default for Network {
    fn default() -> Self {
        Self::new(|name| std::env::var_os(name))
    }
}

impl std::fmt::Debug for Network {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Network")
    }
}

impl Network {
    pub fn new(variable: impl Fn(&str) -> Option<OsString> + Send + Sync + 'static) -> Self {
        Self(Arc::new(variable))
    }

    /// The proxy between here and this server. This computer is always reached directly.
    pub fn proxy(&self, address: &ModelAddress) -> Option<Proxy> {
        if address.on_this_computer() || self.excepted(address.host()) {
            return None;
        }
        let own: &[&str] = if address.secure() {
            &["https_proxy", "HTTPS_PROXY"]
        } else {
            &["http_proxy", "HTTP_PROXY"]
        };
        own.iter()
            .chain(&["all_proxy", "ALL_PROXY"])
            .find_map(|name| ureq::Proxy::new(&self.text(name)?).ok())
            .map(Proxy)
    }

    /// `no_proxy` lists hosts. A leading dot also stands for everything below that name.
    fn excepted(&self, host: &str) -> bool {
        let Some(list) = self.text("no_proxy").or_else(|| self.text("NO_PROXY")) else {
            return false;
        };
        let host = host.trim_matches(['[', ']']);
        list.split(',').map(str::trim).any(|entry| {
            let entry = entry.to_ascii_lowercase();
            entry == "*"
                || entry.trim_matches(['[', ']']) == host
                || entry.strip_prefix('.').is_some_and(|name| {
                    !name.is_empty() && (name == host || host.ends_with(&entry))
                })
        })
    }

    fn text(&self, name: &str) -> Option<String> {
        let text = (self.0)(name)?.into_string().ok()?;
        (!text.trim().is_empty()).then(|| text.trim().to_owned())
    }

    /// Settings for requests to this server. No redirects: a request goes to this address or
    /// nowhere, and never without encryption where the address asks for it. A proxy only opens a
    /// tunnel, so the certificate check always covers the server itself.
    pub fn config(&self, address: &ModelAddress) -> ConfigBuilder<AgentScope> {
        let proxy = self.proxy(address);
        let mut tls = TlsConfig::builder();
        if address.secure() || proxy.is_some() {
            tls = tls.root_certs(self.roots());
        }
        ureq::Agent::config_builder()
            .https_only(address.secure())
            .proxy(proxy.map(|proxy| proxy.0))
            .tls_config(tls.build())
            .max_redirects(0)
    }

    /// The authorities this system trusts. Where NDMS cannot read them, the ones it was built
    /// with: Mozilla's list.
    fn roots(&self) -> RootCerts {
        #[cfg(target_os = "linux")]
        if let Some(certificates) = system::authorities(&*self.0) {
            return RootCerts::new_with_certs(&certificates);
        }
        RootCerts::WebPki
    }
}

/// A proxy without the name and password its address may hold.
#[derive(Clone, PartialEq, Eq)]
pub struct Proxy(ureq::Proxy);

impl std::fmt::Display for Proxy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let scheme = self.0.protocol().to_string().to_ascii_lowercase();
        write!(f, "{scheme}://{}:{}", self.0.host(), self.0.port())
    }
}

impl std::fmt::Debug for Proxy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Proxy({self})")
    }
}

/// The certificates OpenSSL trusts on Linux, which .NET reads as well.
#[cfg(target_os = "linux")]
mod system {
    use std::collections::BTreeSet;
    use std::fs::File;
    use std::io::Read;
    use std::path::{Path, PathBuf};

    use ureq::tls::{Certificate, PemItem, parse_pem};

    use super::Lookup;

    const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;
    const MAX_FILES: usize = 4096;
    /// Debian, Fedora, older Fedora, openSUSE and Alpine.
    const FILES: [&str; 5] = [
        "/etc/ssl/certs/ca-certificates.crt",
        "/etc/pki/ca-trust/extracted/pem/tls-ca-bundle.pem",
        "/etc/pki/tls/certs/ca-bundle.crt",
        "/etc/ssl/ca-bundle.pem",
        "/etc/ssl/cert.pem",
    ];
    const FOLDERS: [&str; 2] = ["/etc/ssl/certs", "/etc/pki/tls/certs"];

    /// `SSL_CERT_FILE` and `SSL_CERT_DIR` each stand in for their usual place. When one is set and
    /// nothing is found, nothing is trusted: the user's choice is not replaced by another list.
    pub(super) fn authorities(variable: &Lookup) -> Option<Vec<Certificate<'static>>> {
        let file = variable("SSL_CERT_FILE").map(PathBuf::from);
        let folders = variable("SSL_CERT_DIR");
        let chosen = file.is_some() || folders.is_some();
        let mut found = BTreeSet::new();
        match file {
            Some(file) => read(&file, &mut found),
            None => {
                if let Some(file) = FILES.iter().find(|file| Path::new(file).is_file()) {
                    read(Path::new(file), &mut found);
                }
            }
        }
        match folders {
            Some(folders) => {
                for folder in std::env::split_paths(&folders) {
                    read_folder(&folder, &mut found);
                }
            }
            None => {
                for folder in FOLDERS {
                    read_folder(Path::new(folder), &mut found);
                }
            }
        }
        (chosen || !found.is_empty()).then(|| {
            let certificates = found.iter();
            certificates
                .map(|der| Certificate::from_der(der).to_owned())
                .collect()
        })
    }

    /// Only the files `openssl rehash` names, such as `5ad8a5d6.0`. OpenSSL reads no others.
    fn read_folder(folder: &Path, found: &mut BTreeSet<Vec<u8>>) {
        let Ok(entries) = std::fs::read_dir(folder) else {
            return;
        };
        let hashed = entries.flatten().filter(|entry| {
            entry.file_name().to_str().is_some_and(|name| {
                name.split_once('.').is_some_and(|(hash, number)| {
                    hash.len() == 8
                        && hash.bytes().all(|byte| byte.is_ascii_hexdigit())
                        && !number.is_empty()
                        && number.bytes().all(|byte| byte.is_ascii_digit())
                })
            })
        });
        for entry in hashed.take(MAX_FILES) {
            read(&entry.path(), found);
        }
    }

    fn read(path: &Path, found: &mut BTreeSet<Vec<u8>>) {
        // Opening a pipe would wait for its other end.
        if !path.is_file() {
            return;
        }
        let mut text = Vec::new();
        let Ok(file) = File::open(path) else {
            return;
        };
        if file.take(MAX_FILE_BYTES).read_to_end(&mut text).is_err() {
            return;
        }
        // A damaged entry ends the file, as it does for OpenSSL.
        for item in parse_pem(&text).map_while(Result::ok) {
            if let PemItem::Certificate(certificate) = item {
                found.insert(certificate.der().to_vec());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ModelProtocol;

    fn network(variables: &'static [(&str, &str)]) -> Network {
        Network::new(move |name| {
            let mut variables = variables.iter();
            variables
                .find(|(key, _)| *key == name)
                .map(|(_, value)| value.into())
        })
    }

    fn proxy(variables: &'static [(&str, &str)], address: &str) -> Option<String> {
        let address = ModelAddress::parse(address, ModelProtocol::OpenAi).unwrap();
        let proxy = network(variables).proxy(&address);
        proxy.map(|proxy| proxy.to_string())
    }

    #[test]
    fn f2032_a_server_takes_the_proxy_of_its_scheme_as_nota_does() {
        const BOTH: &[(&str, &str)] = &[
            ("http_proxy", "plain.example:3128"),
            ("HTTPS_PROXY", "http://user:secret@secure.example:8080/"),
            ("ALL_PROXY", "socks5://any.example"),
        ];
        let found = |address| proxy(BOTH, address);
        assert_eq!(
            found("http://m.example:1").unwrap(),
            "http://plain.example:3128"
        );
        assert_eq!(
            found("https://m.example").unwrap(),
            "http://secure.example:8080"
        );
        let all = &[("ALL_PROXY", "socks5://any.example")];
        assert_eq!(
            proxy(all, "http://m.example").unwrap(),
            "socks5://any.example:1080"
        );
        assert_eq!(
            proxy(all, "https://m.example").unwrap(),
            "socks5://any.example:1080"
        );
        // Lower case goes first, and an empty or unusable value counts as none.
        let two = &[
            ("https_proxy", "a.example:1"),
            ("HTTPS_PROXY", "b.example:1"),
        ];
        assert_eq!(
            proxy(two, "https://m.example").unwrap(),
            "http://a.example:1"
        );
        for unusable in [
            &[("https_proxy", " ")],
            &[("https_proxy", "ftp://proxy.example")],
            &[("http_proxy", "proxy.example:1")],
        ] {
            assert_eq!(proxy(unusable, "https://m.example"), None, "{unusable:?}");
        }
    }

    #[test]
    fn f2032_this_computer_and_the_excepted_hosts_are_reached_directly() {
        const VARIABLES: &[(&str, &str)] = &[
            ("all_proxy", "http://proxy.example:1"),
            (
                "no_proxy",
                "studio.lan, .Models.example,192.0.2.4,[2001:db8::1],,.",
            ),
        ];
        for direct in [
            "localhost:1",
            "models.localhost:1",
            "127.0.0.1:1",
            "[::1]:1",
            "studio.lan:1",
            "models.example:1",
            "https://api.models.example",
            "192.0.2.4:1",
            "[2001:db8::1]:1",
        ] {
            assert_eq!(proxy(VARIABLES, direct), None, "{direct}");
        }
        for through in [
            "other.studio.lan:1",
            "notmodels.example:1",
            "192.0.2.5:1",
            "models.example.org:1",
        ] {
            assert!(proxy(VARIABLES, through).is_some(), "{through}");
        }
        let all = &[("all_proxy", "http://proxy.example:1"), ("NO_PROXY", "*")];
        assert_eq!(proxy(all, "https://m.example"), None);
    }

    #[test]
    fn f2032_a_proxy_password_is_never_shown() {
        let network = network(&[("https_proxy", "http://user:secret@proxy.example:1")]);
        let address = ModelAddress::parse("https://m.example", ModelProtocol::OpenAi).unwrap();
        let proxy = network.proxy(&address).unwrap();
        for text in [format!("{proxy}"), format!("{proxy:?} {network:?}")] {
            assert!(!text.contains("secret") && !text.contains("user"), "{text}");
        }
        assert_eq!(proxy.0.password(), Some("secret"));
    }
}
