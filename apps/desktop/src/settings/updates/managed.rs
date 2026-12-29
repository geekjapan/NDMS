// SPDX-License-Identifier: AGPL-3.0-only

use ndms_catalog::Cancellation;
use serde_json::Value;
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    thread::JoinHandle,
    time::Duration,
};

const NAMESPACE: &str = "io.github.geekjapan.ndms";
const DESKTOP: &str = "NDMS.AppDir/usr/bin/ndms-desktop";
const CURRENT: &str = env!("CARGO_PKG_VERSION");
const PYTHON: &str = "/usr/bin/python3";

fn target() -> String {
    format!("{}-unknown-linux-gnu", std::env::consts::ARCH)
}

fn checksum(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

#[derive(Debug, PartialEq, Clone)]
pub(super) struct Asset {
    pub(super) version: String,
    url: String,
    pub(super) size: u64,
    digest: String,
}

impl Asset {
    pub(super) fn select(tag: &str, assets: &[Value]) -> Option<Self> {
        let version = tag.strip_prefix('v').unwrap_or(tag);
        let name = format!("NDMS-{version}-{}.AppImage", target());
        let url = format!("https://github.com/geekjapan/NDMS/releases/download/{tag}/{name}");
        let mut matching = assets
            .iter()
            .filter(|asset| asset["name"].as_str() == Some(&name));
        let asset = matching.next()?;
        let size = asset["size"].as_u64()?;
        let digest = asset["digest"].as_str()?.strip_prefix("sha256:")?;
        (matching.next().is_none()
            && asset["browser_download_url"].as_str()? == url
            && (1..=4 * 1024 * 1024 * 1024).contains(&size)
            && checksum(digest))
        .then(|| Self {
            version: version.into(),
            url,
            size,
            digest: digest.to_owned(),
        })
    }

    pub(super) fn approved(&self, digest: &str) -> bool {
        self.digest.eq_ignore_ascii_case(digest.trim())
    }

    fn open(&self) -> io::Result<Box<dyn Read>> {
        let agent = ureq::Agent::config_builder()
            .https_only(true)
            .proxy(None)
            .max_redirects(0)
            .http_status_as_error(false)
            .timeout_connect(Some(Duration::from_secs(10)))
            .timeout_recv_body(Some(Duration::from_secs(15)))
            .timeout_global(Some(Duration::from_secs(600)))
            .build()
            .new_agent();
        let get = |url: &str| {
            agent
                .get(url)
                .header("User-Agent", "NDMS-update")
                .call()
                .map_err(|_| io::Error::other("Download failed"))
        };
        let mut response = get(&self.url)?;
        if response.status().is_redirection() {
            let url = response
                .headers()
                .get("location")
                .and_then(|h| h.to_str().ok())
                .filter(|value| valid_redirect(value))
                .ok_or(io::ErrorKind::InvalidData)?;
            response = get(url)?;
        }
        if response.status() != 200 {
            return Err(io::Error::other("Download failed"));
        }
        Ok(Box::new(response.into_body().into_reader()))
    }
}

fn valid_redirect(value: &str) -> bool {
    let Ok(uri) = value.parse::<ureq::http::Uri>() else {
        return false;
    };
    uri.scheme_str() == Some("https")
        && uri
            .authority()
            .is_some_and(|a| a.as_str() == "release-assets.githubusercontent.com")
        && !value.contains(['#', '\\'])
}

#[derive(Clone)]
pub(super) struct Installation {
    root: PathBuf,
    active: String,
}

impl Installation {
    pub(super) fn running() -> Option<Self> {
        if !cfg!(all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )) || ![PYTHON, "/usr/bin/readelf", "/usr/bin/unsquashfs"]
            .into_iter()
            .all(|tool| Path::new(tool).is_file())
        {
            return None;
        }
        Self::at(&std::env::current_exe().ok()?)
    }

    fn at(exe: &Path) -> Option<Self> {
        let version_dir = exe.ancestors().nth(4)?;
        let active = version_dir.file_name()?.to_str()?.to_owned();
        let namespace = version_dir.parent()?.parent()?;
        let root = namespace.parent()?.to_owned();
        let install = Self { root, active };
        let state = namespace.join("state.sqlite3");
        (checksum(&install.active)
            && install.executable(&install.active) == exe
            && exe.canonicalize().ok()? == exe
            && state.symlink_metadata().ok()?.is_file()
            && !state.metadata().ok()?.permissions().readonly())
        .then_some(install)
    }

    fn executable(&self, digest: &str) -> PathBuf {
        self.root
            .join(NAMESPACE)
            .join("versions")
            .join(digest)
            .join(DESKTOP)
    }

    fn run(&self, step: &str, version: &str, digest: &str, source: &Path) -> io::Result<String> {
        // Load only the tools that were built into this copy of NDMS. The
        // downloaded payload and the user's working directory are never imports.
        let tools = tempfile::tempdir()?;
        macro_rules! bundle {
            ($($file:literal),+) => { $(
                fs::write(tools.path().join($file), include_bytes!(concat!("../../../../../tools/package/", $file)))?;
            )+ }
        }
        bundle!(
            "native.py",
            "inventory.py",
            "source_crates.py",
            "source_build.py",
            "package.py",
            "update.py"
        );
        let output = Command::new(PYTHON)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .current_dir(tools.path())
            .args(["-I", "-B", "-c", include_str!("managed.py")])
            .arg(tools.path())
            .arg(step)
            .arg(&self.root)
            .args([&target(), &self.active, CURRENT, version, digest])
            .arg(source)
            .output()?;
        if !output.status.success() {
            return Err(io::Error::other(
                "NDMS package verification or activation failed",
            ));
        }
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
    }
}

pub(crate) struct Ready {
    install: Installation,
    version: String,
    manifest: String,
    staging: tempfile::TempDir,
}

impl Ready {
    fn run(&self, step: &str) -> io::Result<()> {
        self.install.run(
            step,
            &self.version,
            &self.manifest,
            &self.staging.path().join("NDMS.AppDir"),
        )?;
        Ok(())
    }

    pub(crate) fn apply(&self) -> io::Result<PathBuf> {
        self.run("apply")?;
        Ok(self.install.executable(&self.manifest))
    }

    pub(crate) fn restore(&self) -> io::Result<()> {
        self.run("restore")
    }
}

pub(super) struct Download {
    cancel: Cancellation,
    received: Arc<AtomicU64>,
    size: u64,
    pub(super) worker: JoinHandle<io::Result<Ready>>,
}

impl Download {
    pub(super) fn start(
        install: Installation,
        asset: Asset,
        approved: &str,
        #[cfg(test)] fixture: Option<PathBuf>,
    ) -> io::Result<Self> {
        if !asset.approved(approved) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let size = asset.size;
        let cancel = Cancellation::default();
        let received = Arc::new(AtomicU64::new(0));
        let stop = cancel.clone();
        let progress = received.clone();
        let worker = std::thread::Builder::new()
            .name("NDMS update".into())
            .spawn(move || {
                let staging = tempfile::Builder::new().prefix("ndms-update-").tempdir()?;
                let image = staging.path().join("update.AppImage");
                #[cfg(test)]
                let input: Box<dyn Read> = match fixture {
                    Some(path) => Box::new(File::open(path)?),
                    None => asset.open()?,
                };
                #[cfg(not(test))]
                let input = asset.open()?;
                download(input, File::create_new(&image)?, size, &stop, &progress)?;
                let manifest = install.run("unpack", &asset.version, &asset.digest, &image)?;
                if !checksum(&manifest) {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                fs::remove_file(image)?;
                Ok(Ready {
                    install,
                    version: asset.version,
                    manifest,
                    staging,
                })
            })?;
        Ok(Self {
            cancel,
            received,
            size,
            worker,
        })
    }

    pub(super) fn progress(&self) -> f32 {
        self.received.load(Ordering::Relaxed) as f32 / self.size as f32
    }

    pub(super) fn cancel(&self) {
        self.cancel.cancel();
    }

    pub(super) fn cancelled(&self) -> bool {
        self.cancel.check().is_err()
    }
}

fn download(
    mut input: impl Read,
    mut file: impl Write,
    size: u64,
    cancel: &Cancellation,
    progress: &AtomicU64,
) -> io::Result<()> {
    let mut buffer = [0; 65536];
    let mut received = 0;
    loop {
        if cancel.check().is_err() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let count = input.read(&mut buffer)?;
        if count == 0 {
            return if received == size {
                Ok(())
            } else {
                Err(io::ErrorKind::UnexpectedEof.into())
            };
        }
        received += count as u64;
        if received > size {
            return Err(io::ErrorKind::InvalidData.into());
        }
        file.write_all(&buffer[..count])?;
        progress.store(received, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::updates::{Check, Updates, compare};

    fn asset(digest: &str, size: u64) -> Value {
        let name = format!("NDMS-2.1.0-{}.AppImage", target());
        serde_json::json!({
            "name": name,
            "browser_download_url": format!("https://github.com/geekjapan/NDMS/releases/download/v2.1.0/{name}"),
            "digest": format!("sha256:{digest}"), "size": size
        })
    }

    #[test]
    fn f1964_select_only_one_matching_ndms_package_and_trusted_redirect() {
        let valid = asset(&"a".repeat(64), 128);
        let selected = |items: &[Value]| Asset::select("v2.1.0", items);
        assert!(selected(std::slice::from_ref(&valid)).is_some());
        assert!(selected(&[valid.clone(), valid.clone()]).is_none());
        for (name, value) in [
            ("name", Value::from("Nota-2.1.0-x86_64.AppImage")),
            (
                "browser_download_url",
                Value::from("https://example.invalid/foreign"),
            ),
            ("size", Value::from(0)),
            ("size", Value::from(u64::MAX)),
            ("digest", Value::Null),
            ("digest", Value::from("sha256:123")),
        ] {
            let mut other = valid.clone();
            other[name] = value;
            assert!(selected(&[other]).is_none(), "{name}");
        }
        assert!(valid_redirect(
            "https://release-assets.githubusercontent.com/a?b=c"
        ));
        for url in [
            "http://release-assets.githubusercontent.com/a",
            "https://release-assets.githubusercontent.com.evil.invalid/a",
            "https://release-assets.githubusercontent.com@invalid.test",
            "https://user@release-assets.githubusercontent.com/a",
            "https://release-assets.githubusercontent.com:9000/a",
            "file:///tmp/a",
        ] {
            assert!(!valid_redirect(url));
        }
    }

    #[test]
    fn f1964_download_requires_exact_length_and_can_be_cancelled() {
        let progress = AtomicU64::new(0);
        let stop = Cancellation::default();
        let mut output = Vec::new();
        download(&b"abc"[..], &mut output, 3, &stop, &progress).unwrap();
        assert_eq!(output, b"abc");
        assert_eq!(progress.load(Ordering::Relaxed), 3);
        for (size, error) in [
            (2, io::ErrorKind::InvalidData),
            (4, io::ErrorKind::UnexpectedEof),
        ] {
            assert_eq!(
                download(&b"abc"[..], io::sink(), size, &stop, &progress)
                    .unwrap_err()
                    .kind(),
                error
            );
        }
        stop.cancel();
        assert_eq!(
            download(&b"abc"[..], io::sink(), 3, &stop, &progress)
                .unwrap_err()
                .kind(),
            io::ErrorKind::Interrupted
        );
    }

    #[cfg(target_os = "linux")]
    impl Updates {
        pub(crate) fn managed_fixture(&mut self, root: &Path) -> String {
            let output = Command::new(PYTHON)
                .args(["-I", "-B", "-c", "import sys; sys.path.insert(0,sys.argv[1]); from test_managed import make_fixture; make_fixture(*sys.argv[2:])"])
                .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/src/settings/updates"))
                .arg(root).arg(CURRENT)
                .output().unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            let line = String::from_utf8(output.stdout).unwrap();
            let (active, digest) = line.trim().split_once(' ').unwrap();
            let exe = root
                .join("sandbox")
                .join(NAMESPACE)
                .join("versions")
                .join(active)
                .join(DESKTOP);
            let install = Installation::at(&exe).unwrap();
            assert!(self.installation.set(Some(install)).is_ok());
            let path = root.join("fixture.AppImage");
            let release = serde_json::json!({
                "tag_name":"v2.1.0", "draft":false, "prerelease":false,
                "assets":[asset(digest, path.metadata().unwrap().len())],
            });
            self.outcome = Some(compare(release.to_string().as_bytes(), CURRENT));
            assert!(matches!(self.outcome, Some(Check::New(_))));
            self.fixture = Some(path);
            self.test_query = Some(|| panic!("unexpected release check"));
            digest.to_owned()
        }

        pub(crate) fn finish_transfer(
            &mut self,
            ctx: &eframe::egui::Context,
            prefs: &mut crate::settings::Preferences,
        ) {
            let deadline = std::time::Instant::now() + Duration::from_secs(15);
            assert!(matches!(
                self.transfer,
                super::super::Transfer::Downloading(_)
            ));
            while matches!(self.transfer, super::super::Transfer::Downloading(_)) {
                assert!(std::time::Instant::now() < deadline);
                self.poll(ctx, prefs);
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }
}
