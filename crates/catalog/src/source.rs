// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};

use ndms_network::Network;
use sha2::{Digest, Sha256};
use url::{Host, Url};

use crate::{Cancellation, Error, Kind, catalog::MAX_CATALOG_BYTES, payload::plugin::Format};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source(Location);

#[derive(Clone, Debug, PartialEq, Eq)]
enum Location {
    File { path: PathBuf, selected: PathBuf },
    Http(Url),
    Nota(Kind),
    Archive(Url),
}

impl Source {
    pub fn file(path: &Path) -> Result<Self, Error> {
        Ok(Self(Location::File {
            path: path.canonicalize()?,
            selected: std::path::absolute(path)?,
        }))
    }

    pub fn loopback(address: &str) -> Result<Self, Error> {
        Ok(Self(Location::Http(loopback(Url::parse(address))?)))
    }

    /// The fixed schema-1 indexes used by Nota. Loading still needs an explicit UI action.
    pub fn nota(kind: Kind) -> Self {
        Self(Location::Nota(kind))
    }

    pub fn registry_kind(&self) -> Option<Kind> {
        match self.0 {
            Location::Nota(kind) => Some(kind),
            _ => None,
        }
    }

    pub fn is_file(&self) -> bool {
        matches!(self.0, Location::File { .. })
    }

    pub fn description(&self) -> String {
        match &self.0 {
            Location::File { path, .. } => path.display().to_string(),
            Location::Http(url) | Location::Archive(url) => url.to_string(),
            Location::Nota(kind) => index_url(*kind).to_owned(),
        }
    }

    pub(crate) fn asset(&self, location: &str) -> Result<Self, Error> {
        match &self.0 {
            Location::File {
                path: index,
                selected,
            } => {
                let folder = index
                    .parent()
                    .ok_or(Error::Invalid("Catalog has no parent folder"))?;
                let path = if location.starts_with("file://") {
                    let url = Url::parse(location)
                        .map_err(|_| Error::Invalid("Invalid local asset URL"))?;
                    if url.host().is_some() || url.query().is_some() || url.fragment().is_some() {
                        return Err(Error::Invalid("Invalid local asset URL"));
                    }
                    url.to_file_path()
                        .map_err(|_| Error::Invalid("Invalid local asset path"))?
                } else {
                    if location.contains("://") {
                        return Err(Error::Invalid("Asset is outside the local catalog folder"));
                    }
                    folder.join(location)
                };
                let relative = path
                    .strip_prefix(folder)
                    .or_else(|_| path.strip_prefix(selected.parent().unwrap_or(folder)));
                if !relative.is_ok_and(|rel| {
                    !rel.as_os_str().is_empty()
                        && rel
                            .components()
                            .all(|part| matches!(part, std::path::Component::Normal(_)))
                }) {
                    return Err(Error::Invalid("Asset is outside the local catalog folder"));
                }
                let path = path.canonicalize()?;
                if !path.starts_with(folder) {
                    return Err(Error::Invalid("Asset is outside the local catalog folder"));
                }
                Ok(Self(Location::File {
                    selected: path.clone(),
                    path,
                }))
            }
            Location::Nota(kind) => Ok(Self(Location::Archive(archive_url(*kind, location)?))),
            Location::Archive(_) => Err(Error::Unavailable),
            Location::Http(index) => {
                let url = loopback(index.join(location))?;
                if index.origin() != url.origin() {
                    return Err(Error::Invalid("Asset is outside the catalog's HTTP origin"));
                }
                Ok(Self(Location::Http(url)))
            }
        }
    }

    pub(crate) fn index(&self, cancel: &Cancellation) -> Result<Vec<u8>, Error> {
        cancel.check()?;
        let mut bytes = Vec::new();
        copy(
            &mut *self.reader(cancel)?,
            &mut bytes,
            MAX_CATALOG_BYTES,
            cancel,
            |_| {},
        )?;
        Ok(bytes)
    }

    pub(crate) fn reader(&self, cancel: &Cancellation) -> Result<Box<dyn Read>, Error> {
        match &self.0 {
            Location::File { path, .. } => Ok(Box::new(regular_file(path)?)),
            Location::Nota(kind) => {
                read_public(index_url(*kind), false, cancel, &Network::default())
            }
            Location::Archive(url) => read_public(url.as_str(), true, cancel, &Network::default()),
            Location::Http(url) => read_loopback(url, Duration::from_secs(12)),
        }
    }
}

fn read_loopback(url: &Url, idle: Duration) -> Result<Box<dyn Read>, Error> {
    let config = ureq::Agent::config_builder()
        .proxy(None)
        .max_redirects(0)
        .timeout_connect(Some(Duration::from_secs(1)));
    let agent = until_idle(config, idle).build().new_agent();
    let response = agent.get(url.as_str()).call().map_err(Error::Source)?;
    if response.status() != 200 {
        return Err(Error::Invalid("Catalog source must return HTTP 200"));
    }
    Ok(Box::new(response.into_body().into_reader()))
}

/// Archives can be large and connections slow, so only a silent connection is given up.
/// The catalog size limits the transfer, and the user can cancel it.
fn until_idle(
    config: ureq::config::ConfigBuilder<ureq::typestate::AgentScope>,
    idle: Duration,
) -> ureq::config::ConfigBuilder<ureq::typestate::AgentScope> {
    config.timeout_per_read(Some(idle))
}

pub(crate) fn index_url(kind: Kind) -> &'static str {
    match kind {
        Kind::Skill => "https://nota-daw.github.io/nota-skill-registry/index.json",
        Kind::SamplePack => "https://nota-daw.github.io/nota-samples-registry/index.json",
        Kind::Plugin => "https://nota-daw.github.io/nota-plugins-registry/index.json",
        Kind::Theme => "https://nota-daw.github.io/nota-themes-registry/index.json",
    }
}

fn archive_url(kind: Kind, location: &str) -> Result<Url, Error> {
    const BAD: Error = Error::Invalid("Expected a GitHub archive for this Nota registry");
    let url = Url::parse(location).map_err(|_| BAD)?;
    let path = location.strip_prefix("https://github.com/").ok_or(BAD)?;
    let known = match (kind, Format::of(path)) {
        (Kind::Plugin, format) => format.is_some(),
        (Kind::SamplePack, Some(Format::Tar)) => true,
        _ => path.ends_with(".zip"),
    };
    if location != url.as_str() || !known || url.query().is_some() || url.fragment().is_some() {
        return Err(BAD);
    }
    let parts: Vec<_> = path.split('/').collect();
    if parts.iter().any(|s| {
        s.is_empty()
            || *s == "."
            || *s == ".."
            || !s
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-+".contains(&b))
    }) {
        return Err(BAD);
    }
    match (kind, parts.as_slice()) {
        (
            Kind::Skill,
            [
                "nota-daw",
                "nota-skill-registry",
                "releases",
                "download",
                _,
                _,
            ],
        )
        | (Kind::Plugin, [_, _, "releases", "download", _, _])
        | (Kind::SamplePack, [_, _, "releases", "download", _, _] | [_, _, "archive", _]) => {
            Ok(url)
        }
        _ => Err(BAD),
    }
}

// GitHub returns a temporary signed download URL. Never persist or report it.
fn archive_redirect(initial: &str, location: &str) -> Result<Url, Error> {
    let url = Url::parse(location).map_err(|_| Error::Unavailable)?;
    let path = initial
        .strip_prefix("https://github.com/")
        .ok_or(Error::Unavailable)?;
    let trusted = match path.split('/').collect::<Vec<_>>().as_slice() {
        [owner, repo, "archive", file] => {
            let folder = if file.ends_with(".zip") {
                "zip"
            } else {
                "tar.gz"
            };
            url.host_str() == Some("codeload.github.com")
                && url
                    .path()
                    .starts_with(&format!("/{owner}/{repo}/{folder}/"))
        }
        [_, _, "releases", "download", _, _] => {
            url.host_str() == Some("release-assets.githubusercontent.com")
        }
        _ => false,
    };
    if !trusted
        || url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
        || url.fragment().is_some()
    {
        return Err(Error::Invalid("Unexpected GitHub archive redirect"));
    }
    Ok(url)
}

fn read_public(
    address: &str,
    archive: bool,
    cancel: &Cancellation,
    network: &Network,
) -> Result<Box<dyn Read>, Error> {
    #[cfg(test)]
    if plugin_tests::RESPONSES.with_borrow(Option::is_some) {
        return public_response(address, archive, cancel, plugin_tests::respond);
    }
    public_response(address, archive, cancel, |address| {
        let config = ureq::Agent::config_builder()
            .https_only(true)
            .max_redirects(0)
            .http_status_as_error(false)
            .timeout_resolve(Some(Duration::from_secs(5)))
            .timeout_connect(Some(Duration::from_secs(5)));
        let config = if archive {
            until_idle(config, Duration::from_secs(15))
        } else {
            config.timeout_global(Some(Duration::from_secs(20)))
        };
        network
            .agent(address, config)
            .get(address)
            .header("User-Agent", "NDMS-catalog")
            .call()
            .map_err(|_| Error::Invalid("Could not reach the public catalog or archive"))
    })
}

fn public_response(
    address: &str,
    archive: bool,
    cancel: &Cancellation,
    mut get: impl FnMut(&str) -> Result<ureq::http::Response<ureq::Body>, Error>,
) -> Result<Box<dyn Read>, Error> {
    cancel.check()?;
    let mut response = get(address)?;
    if archive && matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
        let location = response
            .headers()
            .get("location")
            .and_then(|header| header.to_str().ok())
            .ok_or(Error::Unavailable)?;
        let redirect = archive_redirect(address, location)?;
        cancel.check()?;
        response = get(redirect.as_str())?;
    }
    cancel.check()?;
    if response.status() != 200 {
        return Err(Error::Invalid(
            "Public catalog or archive did not return HTTP 200",
        ));
    }
    Ok(Box::new(response.into_body().into_reader()))
}

fn loopback(url: Result<Url, url::ParseError>) -> Result<Url, Error> {
    let url = url.map_err(|_| Error::Invalid("Invalid loopback URL"))?;
    let host_is_loopback = match url.host() {
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        _ => false,
    };
    if url.scheme() != "http"
        || !host_is_loopback
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(Error::Invalid(
            "Use a numeric HTTP loopback URL without credentials, query or fragment",
        ));
    }
    Ok(url)
}

pub(crate) fn regular_file(path: &Path) -> Result<File, Error> {
    if !fs::symlink_metadata(path)?.is_file() {
        return Err(Error::Invalid("Expected a regular file"));
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(Error::Invalid("Expected a regular file"));
    }
    Ok(file)
}

pub(crate) fn copy(
    reader: &mut dyn Read,
    writer: &mut dyn Write,
    limit: u64,
    cancel: &Cancellation,
    mut progress: impl FnMut(u64),
) -> Result<u64, Error> {
    let mut buffer = [0; 32 * 1024];
    let mut bytes = 0;
    loop {
        cancel.check()?;
        let remaining = ((limit - bytes + 1).min(buffer.len() as u64)) as usize;
        let n = match reader.read(&mut buffer[..remaining]) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        if n == 0 {
            return Ok(bytes);
        }
        bytes += n as u64;
        if bytes > limit {
            return Err(Error::Invalid("Catalog or package exceeds its size limit"));
        }
        writer.write_all(&buffer[..n])?;
        progress(bytes);
    }
}

pub fn sha256(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

#[cfg(test)]
pub(crate) mod plugin_tests;

#[cfg(test)]
mod public_tests {
    use super::*;

    #[test]
    fn fixed_registries_only_accept_their_own_kinds_of_archive() {
        let skill = Source::nota(Kind::Skill);
        let pack = Source::nota(Kind::SamplePack);
        let file =
            "https://github.com/nota-daw/nota-skill-registry/releases/download/v1.2/demo.zip";
        assert_eq!(skill.asset(file).unwrap().description(), file);
        let foreign = "https://github.com/example/audio/releases/download/v1/demo.zip";
        assert!(skill.asset(foreign).is_err());
        assert!(pack.asset(foreign).is_ok());
        assert!(
            pack.asset("https://github.com/example/audio/archive/1.2.3.zip")
                .is_ok()
        );
        for tar in [
            "https://github.com/example/audio/archive/1.2.3.tar.gz",
            "https://github.com/example/audio/releases/download/v1/demo.tar.xz",
        ] {
            assert_eq!(pack.asset(tar).unwrap().description(), tar);
            assert!(skill.asset(tar).is_err());
        }
        assert!(Source::nota(Kind::Theme).asset(file).is_err());
        assert!(Source::nota(Kind::Plugin).asset(foreign).is_ok());
        assert!(
            Source::nota(Kind::Plugin)
                .asset("https://github.com/example/audio/archive/1.2.3.zip")
                .is_err()
        );
        for bad in [
            "file:///tmp/demo.zip",
            "https://loopback.invalid/audio/demo.zip",
            "https://github.com:8080/a/b/archive/foo.zip",
            "https://user@github.com/a/b/archive/bar.zip",
            "http://127.0.0.1:80/main.zip",
            "https://github.com/a/b/archive/sub%2Fdemo.zip",
            "https://github.com/a/b/archive/demo.zip?test=foo.zip",
            "https://github.com/a/b/archive/demo.zip#foo.zip",
            "https://github.com/a/b/other/demo.zip",
            "https://github.com/a/b/archive/skip/../demo.zip",
            "https://github.com/a/b/archive/other.exe",
            "https://github.com/a/b/releases/download/v1/",
        ] {
            assert!(pack.asset(bad).is_err(), "{bad}");
        }
        assert_eq!(
            skill.description(),
            "https://nota-daw.github.io/nota-skill-registry/index.json"
        );
        assert!(Source::loopback(&skill.description()).is_err());
        assert!(skill.asset(file).unwrap().asset(file).is_err());
    }

    /// The first line that reaches a proxy on this computer while `work` runs. The proxy turns every
    /// request away, so nothing leaves the computer.
    fn asked_of_a_proxy(work: impl FnOnce(&ndms_network::Network)) -> String {
        use std::io::{BufRead, BufReader, Write};
        let proxy = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = proxy.local_addr().unwrap();
        let asked = std::thread::spawn(move || {
            let (mut stream, _) = proxy.accept().unwrap();
            let mut line = String::new();
            BufReader::new(&stream).read_line(&mut line).unwrap();
            let _ = stream.write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n");
            line.trim_end().to_owned()
        });
        let network = ndms_network::Network::new(move |name| {
            (name == "https_proxy").then(|| address.to_string().into())
        });
        work(&network);
        // If nobody asked, this connection says nothing in their place.
        drop(std::net::TcpStream::connect(address));
        asked.join().unwrap()
    }

    #[test]
    fn f1687_public_indexes_and_archives_are_read_through_the_proxy() {
        let archive = "https://github.com/example/repo/archive/v1.zip";
        for (address, is_archive, host) in [
            (index_url(Kind::Skill), false, "nota-daw.github.io"),
            (archive, true, "github.com"),
        ] {
            let asked = asked_of_a_proxy(|network| {
                let cancel = Cancellation::default();
                assert!(read_public(address, is_archive, &cancel, network).is_err());
            });
            assert_eq!(asked, format!("CONNECT {host}:443 HTTP/1.1"));
        }
    }

    #[test]
    fn github_redirects_require_a_live_request_and_stop_after_one_hop() {
        let archive = "https://github.com/example/repo/archive/v1.zip";
        let target = "https://codeload.github.com/example/repo/zip/v1";
        for (stop, second_redirect, expected) in
            [(true, false, 1), (false, false, 2), (false, true, 2)]
        {
            let mut count = 0;
            let cancel = Cancellation::default();
            let result = public_response(archive, true, &cancel, |url| {
                count += 1;
                assert_eq!(url, if count == 1 { archive } else { target });
                if stop {
                    cancel.cancel();
                }
                let status = if count == 1 || second_redirect {
                    302
                } else {
                    200
                };
                Ok(ureq::http::Response::builder()
                    .status(status)
                    .header("Location", target)
                    .body(ureq::Body::builder().data(b"synthetic".to_vec()))
                    .unwrap())
            });
            assert_eq!(count, expected);
            if stop {
                assert!(matches!(result, Err(Error::Cancelled)));
            } else if second_redirect {
                assert!(result.is_err());
            } else {
                assert_eq!(io::read_to_string(result.unwrap()).unwrap(), "synthetic");
            }
        }
    }

    /// Nota's `RegistryClient` downloads without a time limit.
    #[test]
    fn f1687_a_slow_download_ends_only_when_the_connection_goes_silent() {
        use std::{net::TcpListener, sync::mpsc, thread, time::Instant};
        const IDLE: Duration = Duration::from_millis(1500);
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = Url::parse(&format!("http://{}/a.zip", server.local_addr().unwrap())).unwrap();
        let (done, finished) = mpsc::channel::<()>();
        let sender = thread::spawn(move || {
            let (mut socket, _) = server.accept().unwrap();
            let _ = socket.read(&mut [0; 1024]).unwrap();
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 64\r\n\r\n")
                .unwrap();
            for _ in 0..12 {
                thread::sleep(IDLE / 8);
                socket.write_all(b"data").unwrap();
            }
            // Keep the connection open without sending the rest.
            let _ = finished.recv();
        });
        let mut reader = read_loopback(&url, IDLE).unwrap();
        let started = Instant::now();
        let mut received = [0; 48];
        reader.read_exact(&mut received).unwrap();
        assert!(started.elapsed() > IDLE);
        assert!(reader.read(&mut [0; 16]).is_err());
        drop(done);
        sender.join().unwrap();
    }

    #[test]
    fn github_archive_destinations_are_scoped_to_the_archive_type() {
        let release = "https://github.com/example/repo/releases/download/v1/demo.zip";
        let archive = "https://github.com/example/repo/archive/v1.zip";
        let asset = "https://release-assets.githubusercontent.com/example/demo.zip?part=1";
        let snapshot = "https://codeload.github.com/example/repo/zip/v1";
        assert!(archive_redirect(release, asset).is_ok());
        let tar = "https://github.com/example/repo/archive/v1.tar.gz";
        let tar_snapshot = "https://codeload.github.com/example/repo/tar.gz/v1";
        assert!(archive_redirect(tar, tar_snapshot).is_ok());
        assert!(archive_redirect(tar, snapshot).is_err());
        assert!(archive_redirect(archive, tar_snapshot).is_err());
        assert!(
            archive_redirect(
                "https://github.com/example/archive/releases/download/archive/demo.zip",
                asset
            )
            .is_ok()
        );
        assert!(
            archive_redirect(
                "https://github.com/archive/repo/archive/v1.zip",
                "https://codeload.github.com/archive/repo/zip/v1"
            )
            .is_ok()
        );
        assert!(archive_redirect(archive, snapshot).is_ok());
        assert!(archive_redirect(archive, asset).is_err());
        assert!(archive_redirect(release, snapshot).is_err());
        assert!(
            archive_redirect(archive, "https://codeload.github.com/example/other/zip/v1").is_err()
        );
        for bad in [
            "https://release-assets.githubusercontent.com.invalid/demo",
            "https://example@release-assets.githubusercontent.com/demo",
            "http://release-assets.githubusercontent.com/demo",
            "https://release-assets.githubusercontent.com:8443/demo",
            "https://release-assets.githubusercontent.com/demo#fragment",
            "file:///tmp/demo",
            "//github.com/demo",
        ] {
            assert!(archive_redirect(release, bad).is_err(), "{bad}");
        }
    }

    #[test]
    #[ignore = "contacts the four public Nota indexes, never package URLs"]
    fn public_nota_indexes_load_without_acquiring_artifacts() {
        for kind in [Kind::Plugin, Kind::SamplePack, Kind::Skill, Kind::Theme] {
            let catalog =
                crate::Catalog::load(Source::nota(kind), &Cancellation::default()).unwrap();
            let count = catalog.packages().len();
            let available = catalog
                .packages()
                .iter()
                .filter(|p| catalog.desktop_unavailable_reason(p).is_none())
                .count();
            eprintln!(
                "{kind:?} loaded={count} skipped={} available={available}",
                catalog.skipped()
            );
            assert!(count > 0);
            assert!(catalog.packages().iter().all(|p| p.key.kind == kind));
            if kind == Kind::Plugin {
                assert!(
                    catalog
                        .packages()
                        .iter()
                        .all(|p| p.unavailable_reason().is_some())
                );
            }
        }
    }
}
