// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota ModelAddress and RemoteHost, Copyright (c) 2026 Nota DAW Team and contributors.
// See AUTHORS.

use std::borrow::Cow;
use std::fmt::Write;
use std::net::IpAddr;

use idna::{AsciiDenyList, domain_to_ascii_cow};
use ureq::http::Uri;

use super::ModelProtocol;
use crate::AssistantError;

const MAX_ADDRESS_BYTES: usize = 512;

/// The base address of a model server. It never holds credentials, so it can be saved and shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelAddress {
    secure: bool,
    host: String,
    port: u16,
    path: String,
}

impl ModelAddress {
    /// Read an address as typed. A bare `host:port` uses HTTP. A trailing slash, a query and the
    /// `/v1` of an OpenAI-compatible address are left out.
    pub fn parse(text: &str, protocol: ModelProtocol) -> Result<Self, AssistantError> {
        let text = &ascii(text.trim())?;
        if text.len() > MAX_ADDRESS_BYTES {
            return Err(AssistantError::InvalidAddress);
        }
        let uri = if text.contains("://") {
            text.parse::<Uri>()
        } else {
            format!("http://{text}").parse()
        }
        .map_err(|_| AssistantError::InvalidAddress)?;
        let secure = match uri.scheme_str() {
            Some("http") => false,
            Some("https") => true,
            _ => return Err(AssistantError::InvalidAddress),
        };
        let authority = uri.authority().ok_or(AssistantError::InvalidAddress)?;
        // A user name or password here would end up in the saved settings.
        if authority.as_str().contains('@') || authority.host().is_empty() {
            return Err(AssistantError::InvalidAddress);
        }
        let port = match authority.as_str()[authority.host().len()..].strip_prefix(':') {
            Some(port) => port.parse().map_err(|_| AssistantError::InvalidAddress)?,
            None if secure => 443,
            None => 80,
        };
        if port == 0 {
            return Err(AssistantError::InvalidAddress);
        }
        let mut path = uri.path().trim_end_matches('/');
        if protocol == ModelProtocol::OpenAi
            && path.len() >= 3
            && path.is_char_boundary(path.len() - 3)
            && path[path.len() - 3..].eq_ignore_ascii_case("/v1")
        {
            path = &path[..path.len() - 3];
        }
        Ok(Self {
            secure,
            host: authority.host().to_ascii_lowercase(),
            port,
            path: path.trim_end_matches('/').to_owned(),
        })
    }

    /// Whether the host can only mean this computer. Other names count as remote without a lookup,
    /// so nothing leaves the computer before the user allows the server.
    pub fn on_this_computer(&self) -> bool {
        self.host == "localhost"
            || self.host.ends_with(".localhost")
            || self
                .host
                .trim_matches(['[', ']'])
                .parse::<IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
    }

    pub(super) fn secure(&self) -> bool {
        self.secure
    }

    pub(super) fn host(&self) -> &str {
        &self.host
    }

    /// Plain HTTP to another computer. Others on the network can read the key and the messages.
    pub fn unencrypted_remote(&self) -> bool {
        !self.secure && !self.on_this_computer()
    }

    /// `host:port`, the name a saved API key is filed under.
    pub fn authority(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }

    /// `scheme://host:port`, what the user allows. HTTP and HTTPS need separate permission.
    pub fn origin(&self) -> String {
        let scheme = if self.secure { "https" } else { "http" };
        format!("{scheme}://{}:{}", self.host, self.port)
    }

    pub(super) fn url(&self, path: &str) -> String {
        format!("{}{}{path}", self.origin(), self.path)
    }
}

/// Write a name such as `モデル.example` as the `xn--` name that name servers know. The address is
/// shown and allowed in that form, so a look-alike letter cannot pass for a plain one.
fn ascii(text: &str) -> Result<Cow<'_, str>, AssistantError> {
    if text.is_ascii() {
        return Ok(text.into());
    }
    let (scheme, rest) = match text.split_once("://") {
        Some((scheme, rest)) => (scheme, rest),
        None => ("http", text),
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, path) = rest.split_at(end);
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) if !authority.ends_with(']') => (host, Some(port)),
        _ => (authority, None),
    };
    let host = domain_to_ascii_cow(host.as_bytes(), AsciiDenyList::URL)
        .map_err(|_| AssistantError::InvalidAddress)?;
    let mut text = format!("{scheme}://{host}");
    if let Some(port) = port {
        text.push(':');
        text.push_str(port);
    }
    for byte in path.bytes() {
        if byte.is_ascii() {
            text.push(byte.into());
        } else {
            let _ = write!(text, "%{byte:02X}");
        }
    }
    Ok(text.into())
}

impl std::fmt::Display for ModelAddress {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}{}", self.origin(), self.path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Result<ModelAddress, AssistantError> {
        ModelAddress::parse(text, ModelProtocol::OpenAi)
    }

    #[test]
    fn typed_addresses_become_one_base_address() {
        for (typed, base) in [
            ("127.0.0.1:1234", "http://127.0.0.1:1234"),
            (" localhost:11434/ ", "http://localhost:11434"),
            ("http://Studio.LAN:8080/v1/", "http://studio.lan:8080"),
            (
                "https://models.example/api/V1",
                "https://models.example:443/api",
            ),
            (
                "https://models.example/proxy?x=1#y",
                "https://models.example:443/proxy",
            ),
            ("[::1]:1234", "http://[::1]:1234"),
        ] {
            assert_eq!(parse(typed).unwrap().to_string(), base, "{typed}");
        }
        let ollama = ModelAddress::parse("host:1/v1", ModelProtocol::Ollama).unwrap();
        assert_eq!(ollama.to_string(), "http://host:1/v1");
        assert_eq!(ollama.url("/api/tags"), "http://host:1/v1/api/tags");
        for invalid in [
            "",
            "ftp://host",
            "file:///etc/hosts",
            "http://",
            "host:0",
            "host:99999",
            "host:",
            "user:secret@host:1",
            "https://token@host",
            "two words:1",
        ] {
            assert!(
                matches!(parse(invalid), Err(AssistantError::InvalidAddress)),
                "{invalid}"
            );
        }
        assert!(parse(&"a".repeat(600)).is_err());
    }

    #[test]
    fn f2032_names_in_any_script_become_the_name_a_server_is_looked_up_by() {
        // The names follow RFC 3492, as in the IdnHost Nota uses (RemoteHost.cs:20,42).
        for (typed, base) in [
            ("モデル.example:1234/v1", "http://xn--edktc2a.example:1234"),
            (
                "https://Bücher.example",
                "https://xn--bcher-kva.example:443",
            ),
            (
                "http://studio.lan/モデル",
                "http://studio.lan:80/%E3%83%A2%E3%83%87%E3%83%AB",
            ),
        ] {
            assert_eq!(parse(typed).unwrap().to_string(), base, "{typed}");
        }
        // The Cyrillic letter is seen for what it is.
        let lookalike = parse("https://\u{0430}pple.example").unwrap();
        assert_eq!(lookalike.authority(), "xn--pple-43d.example:443");
        assert!(parse("１２７.0.0.1:1").unwrap().on_this_computer());
        for invalid in [
            "モデル@host",
            "host:１",
            "a\u{2100}b.example",
            "モ デ.example",
        ] {
            assert!(parse(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn only_loopback_counts_as_this_computer() {
        for local in [
            "localhost:1",
            "models.localhost:1",
            "127.8.0.1:1",
            "[::1]:1",
        ] {
            let address = parse(local).unwrap();
            assert!(address.on_this_computer(), "{local}");
            assert!(!address.unencrypted_remote());
        }
        for remote in [
            "192.0.2.4:1",
            "studio.lan:1",
            "localhost.example:1",
            "notlocalhost:1",
            "0.0.0.0:1",
            "[2001:db8::1]:1",
        ] {
            let address = parse(remote).unwrap();
            assert!(!address.on_this_computer(), "{remote}");
            assert!(address.unencrypted_remote());
        }
        let secure = parse("https://models.example").unwrap();
        assert!(!secure.on_this_computer() && !secure.unencrypted_remote());
        assert_eq!(secure.authority(), "models.example:443");
        assert_ne!(
            secure.origin(),
            parse("http://models.example:443").unwrap().origin()
        );
    }
}
