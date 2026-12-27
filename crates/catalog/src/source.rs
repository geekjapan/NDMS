// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};

use sha2::{Digest, Sha256};
use url::{Host, Url};

use crate::{Cancellation, Error};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source(Location);

#[derive(Clone, Debug, PartialEq, Eq)]
enum Location {
    File { path: PathBuf, selected: PathBuf },
    Http(Url),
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

    pub fn is_file(&self) -> bool {
        matches!(self.0, Location::File { .. })
    }

    pub fn description(&self) -> String {
        match &self.0 {
            Location::File { path, .. } => path.display().to_string(),
            Location::Http(url) => url.to_string(),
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
            Location::Http(index) => {
                let url = loopback(index.join(location))?;
                if index.origin() != url.origin() {
                    return Err(Error::Invalid("Asset is outside the catalog's HTTP origin"));
                }
                Ok(Self(Location::Http(url)))
            }
        }
    }

    pub(crate) fn reader(&self) -> Result<Box<dyn Read>, Error> {
        match &self.0 {
            Location::File { path, .. } => Ok(Box::new(regular_file(path)?)),
            Location::Http(url) => {
                let agent: ureq::Agent = ureq::Agent::config_builder()
                    .proxy(None)
                    .max_redirects(0)
                    .timeout_connect(Some(Duration::from_secs(1)))
                    .timeout_recv_body(Some(Duration::from_secs(12)))
                    .timeout_global(Some(Duration::from_secs(15)))
                    .build()
                    .into();
                let response = agent.get(url.as_str()).call().map_err(Error::Source)?;
                if response.status() != 200 {
                    return Err(Error::Invalid("Catalog source must return HTTP 200"));
                }
                Ok(Box::new(response.into_body().into_reader()))
            }
        }
    }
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

pub(crate) fn sha256(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
