// SPDX-License-Identifier: AGPL-3.0-only

#[cfg(windows)]
#[path = "managed/windows.rs"]
mod windows;
#[cfg(windows)]
pub(super) use windows::Installation;
#[cfg(windows)]
pub(crate) use windows::apply_pending;

use ndms_catalog::Cancellation;
use ndms_network::Network;
use serde_json::Value;
#[cfg(any(not(windows), test))]
use std::path::PathBuf;
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::Path,
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    thread::JoinHandle,
    time::Duration,
};

#[cfg(not(windows))]
const NAMESPACE: &str = "io.github.geekjapan.ndms";
#[cfg(not(windows))]
const DESKTOP: &str = "NDMS.AppDir/usr/bin/ndms-desktop";
const CURRENT: &str = env!("CARGO_PKG_VERSION");
#[cfg(not(windows))]
const PYTHON: &str = "/usr/bin/python3";

#[cfg(not(windows))]
fn interpreter() -> &'static str {
    // On macOS the system shim can predate the standard-library modules
    // used by the distribution verifier. Never search the caller's PATH.
    #[cfg(target_os = "macos")]
    {
        const FRAMEWORK: &str = "/Library/Frameworks/Python.framework/Versions/Current/bin/python3";
        if Path::new(FRAMEWORK).is_file() {
            return FRAMEWORK;
        }
    }
    PYTHON
}

#[cfg(not(windows))]
fn verifier() -> Command {
    let mut command = Command::new(interpreter());
    command
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .args(["-I", "-B", "-S", "-c"]);
    command
}

#[cfg(not(windows))]
fn bundled_tools() -> io::Result<tempfile::TempDir> {
    // Load only the tools that were built into this copy of NDMS. The
    // downloaded payload and the user's working directory are never imports.
    let tools = update_dir(None)?;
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
        "windows_setup.py",
        "package.py",
        "update.py"
    );
    Ok(tools)
}

fn update_dir(parent: Option<&Path>) -> io::Result<tempfile::TempDir> {
    let mut builder = tempfile::Builder::new();
    builder.prefix(".ndms-update-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    match parent {
        Some(path) => builder.tempdir_in(path),
        None => builder.tempdir(),
    }
}

fn target() -> String {
    let arch = std::env::consts::ARCH;
    if cfg!(windows) {
        format!("{arch}-pc-windows-msvc")
    } else if cfg!(target_os = "macos") {
        format!("{arch}-apple-darwin")
    } else {
        format!("{arch}-unknown-linux-gnu")
    }
}

fn checksum(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

#[derive(Debug, PartialEq, Clone)]
pub(super) struct Asset {
    version: String,
    image: ReleaseFile,
    receipt: Option<ReleaseFile>,
}

impl Asset {
    pub(super) fn select(tag: &str, assets: &[Value]) -> Option<Self> {
        if !cfg!(any(target_os = "linux", target_os = "macos", windows)) {
            return None;
        }
        Self::for_target(tag, assets, &target())
    }

    fn for_target(tag: &str, assets: &[Value], target: &str) -> Option<Self> {
        let version = tag.strip_prefix('v').unwrap_or(tag);
        let apple = target.ends_with("-apple-darwin");
        let suffix = match target {
            "x86_64-pc-windows-msvc" | "aarch64-pc-windows-msvc" => "-Setup.exe",
            _ if apple => ".dmg",
            _ if target.ends_with("-unknown-linux-gnu") => ".AppImage",
            _ => return None,
        };
        let name = format!("NDMS-{version}-{target}{suffix}");
        let image = ReleaseFile::select(tag, assets, &name)?;
        let receipt = if apple {
            // One release holds both Macs, so its receipts carry the target in their names.
            let named = format!("NDMS-{version}-{target}.artifact.json");
            let receipt = ReleaseFile::select(tag, assets, &named)
                .or_else(|| ReleaseFile::select(tag, assets, "artifact.json"))?;
            if receipt.size > 16 * 1024 * 1024 {
                return None;
            }
            Some(receipt)
        } else {
            None
        };
        Some(Self {
            version: version.into(),
            image,
            receipt,
        })
    }

    fn pin(&self) -> &str {
        &self.receipt.as_ref().unwrap_or(&self.image).digest
    }

    pub(super) fn approved(&self, digest: &str) -> bool {
        self.pin().eq_ignore_ascii_case(digest.trim())
    }
}

#[derive(Debug, PartialEq, Clone)]
struct ReleaseFile {
    url: String,
    size: u64,
    digest: String,
}

impl ReleaseFile {
    fn select(tag: &str, assets: &[Value], name: &str) -> Option<Self> {
        let url = format!("https://github.com/geekjapan/NDMS/releases/download/{tag}/{name}");
        let mut matching = assets
            .iter()
            .filter(|asset| asset["name"].as_str() == Some(name));
        let asset = matching.next()?;
        let size = asset["size"].as_u64()?;
        let digest = asset["digest"].as_str()?.strip_prefix("sha256:")?;
        (matching.next().is_none()
            && asset["browser_download_url"].as_str()? == url
            && (1..=4 * 1024 * 1024 * 1024).contains(&size)
            && checksum(digest))
        .then(|| Self {
            url,
            size,
            digest: digest.to_owned(),
        })
    }

    fn open(&self, network: &Network) -> io::Result<Box<dyn Read>> {
        let get = |url: &str| {
            let config = ureq::Agent::config_builder()
                .https_only(true)
                .max_redirects(0)
                .http_status_as_error(false)
                .timeout_connect(Some(Duration::from_secs(10)))
                .timeout_recv_body(Some(Duration::from_secs(15)))
                .timeout_global(Some(Duration::from_secs(600)));
            network
                .agent(url, config)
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

#[cfg(not(windows))]
#[derive(Clone, PartialEq)]
enum Kind {
    Managed,
    Bundle,
    #[cfg(target_os = "linux")]
    AppImage {
        mount: PathBuf,
    },
}

#[cfg(not(windows))]
#[derive(Clone)]
pub(super) struct Installation {
    kind: Kind,
    root: PathBuf,
    active: String,
}

#[cfg(not(windows))]
impl Installation {
    fn staging(&self) -> io::Result<tempfile::TempDir> {
        let staging = update_dir(match self.kind {
            Kind::Managed => None,
            _ => Some(self.root.parent().ok_or(io::ErrorKind::InvalidInput)?),
        })?;
        // Check verifier prerequisites before requesting any release data.
        let check = verifier()
            .current_dir(staging.path())
            .arg("import hashlib, sqlite3, tomllib; hashlib.file_digest")
            .output()?;
        if !check.status.success() {
            return Err(io::ErrorKind::Unsupported.into());
        }
        Ok(staging)
    }

    pub(super) fn running() -> Option<Self> {
        if !cfg!(any(target_arch = "x86_64", target_arch = "aarch64"))
            || !Path::new(interpreter()).is_file()
        {
            return None;
        }
        let exe = std::env::current_exe().ok()?;
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if cfg!(target_os = "macos") {
            if ![
                "/usr/bin/hdiutil",
                "/usr/bin/codesign",
                "/usr/bin/lipo",
                "/usr/bin/otool",
            ]
            .into_iter()
            .all(|tool| Path::new(tool).is_file())
            {
                return None;
            }
            return Self::bundle(&exe);
        }
        if !cfg!(target_os = "linux")
            || !["/usr/bin/readelf", "/usr/bin/unsquashfs"]
                .into_iter()
                .all(|tool| Path::new(tool).is_file())
        {
            return None;
        }
        if let Some(install) = Self::at(&exe) {
            return Some(install);
        }
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::fs::MetadataExt;
            let mount = PathBuf::from(std::env::var_os("APPDIR")?);
            if mount.metadata().ok()?.dev() != mount.parent()?.metadata().ok()?.dev() {
                return Self::app_image(&exe, mount, std::env::var_os("APPIMAGE")?.into());
            }
        }
        None
    }

    #[cfg(target_os = "linux")]
    fn app_image(exe: &Path, mount: PathBuf, root: PathBuf) -> Option<Self> {
        use std::os::unix::fs::MetadataExt;
        let info = root.symlink_metadata().ok()?;
        if mount.join("usr/bin/ndms-desktop") != exe
            || exe.canonicalize().ok()? != exe
            || !mount.join("usr/share/ndms/package.json").is_file()
            || root.extension()? != "AppImage"
            || root.canonicalize().ok()? != root
            || !info.is_file()
            || info.nlink() != 1
            || info.mode() & 0o6122 != 0o100
            || root.parent()?.metadata().ok()?.permissions().readonly()
        {
            return None;
        }
        Some(Self {
            active: identity(&root).ok()?,
            kind: Kind::AppImage { mount },
            root,
        })
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn bundle(exe: &Path) -> Option<Self> {
        let root = exe.ancestors().nth(3)?;
        if root.file_name()? != "NDMS.app"
            || root.join("Contents/MacOS/ndms-desktop") != exe
            || root.starts_with("/Volumes")
            || root
                .components()
                .any(|c| c.as_os_str() == "AppTranslocation")
            || root.canonicalize().ok()? != root
            || root.parent()?.metadata().ok()?.permissions().readonly()
            || !root.join("Contents/Resources/package.json").is_file()
        {
            return None;
        }
        Some(Self {
            root: root.to_owned(),
            active: identity(root).ok()?,
            kind: Kind::Bundle,
        })
    }

    fn at(exe: &Path) -> Option<Self> {
        let version_dir = exe.ancestors().nth(4)?;
        let active = version_dir.file_name()?.to_str()?.to_owned();
        let namespace = version_dir.parent()?.parent()?;
        let root = namespace.parent()?.to_owned();
        let install = Self {
            root,
            active,
            kind: Kind::Managed,
        };
        let state = namespace.join("state.sqlite3");
        (checksum(&install.active)
            && install.executable(&install.active) == exe
            && exe.canonicalize().ok()? == exe
            && state.symlink_metadata().ok()?.is_file()
            && !state.metadata().ok()?.permissions().readonly())
        .then_some(install)
    }

    fn executable(&self, digest: &str) -> PathBuf {
        #[cfg(target_os = "linux")]
        if matches!(self.kind, Kind::AppImage { .. }) {
            return self.root.clone();
        }
        if self.kind == Kind::Bundle {
            return self.root.join("Contents/MacOS/ndms-desktop");
        }
        self.root
            .join(NAMESPACE)
            .join("versions")
            .join(digest)
            .join(DESKTOP)
    }

    fn run(&self, step: &str, version: &str, digest: &str, source: &Path) -> io::Result<String> {
        let tools = bundled_tools()?;
        let mut command = verifier();
        command
            .current_dir(tools.path())
            .arg(include_str!("managed.py"))
            .arg(tools.path())
            .arg(step)
            .arg(&self.root)
            .args([&target(), &self.active, CURRENT, version, digest])
            .arg(source);
        #[cfg(target_os = "linux")]
        if let Kind::AppImage { mount } = &self.kind {
            command.arg(mount);
        }
        let output = command.output()?;
        if !output.status.success() {
            return Err(io::Error::other(
                "NDMS package verification or activation failed",
            ));
        }
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn identity(path: &Path) -> io::Result<String> {
    use std::os::unix::fs::MetadataExt;
    let meta = path.symlink_metadata()?;
    if !meta.is_dir() && !meta.is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(format!("{}:{}", meta.dev(), meta.ino()))
}

pub(crate) struct Ready {
    install: Installation,
    version: String,
    manifest: String,
    staging: tempfile::TempDir,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    candidate_identity: Option<String>,
}

#[cfg(windows)]
impl Ready {
    pub(crate) fn schedule(self, restart: Option<Command>) -> io::Result<()> {
        self.install
            .schedule(self.staging.path(), &self.version, &self.manifest, restart)?;
        let _ = self.staging.keep();
        Ok(())
    }
}

#[cfg(not(windows))]
impl Ready {
    fn candidate(&self) -> PathBuf {
        self.staging.path().join(match self.install.kind {
            Kind::Bundle => "NDMS.app",
            Kind::Managed => "NDMS.AppDir",
            #[cfg(target_os = "linux")]
            Kind::AppImage { .. } => "update.AppImage",
        })
    }

    fn run(&self, step: &str) -> io::Result<()> {
        self.install
            .run(step, &self.version, &self.manifest, &self.candidate())?;
        Ok(())
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn swap(&mut self, restoring: bool) -> io::Result<()> {
        use rustix::fs::{CWD, RenameFlags, renameat_with};
        let stage = self.candidate();
        let current = &self.install.root;
        let (original, replacement) = if restoring {
            (&stage, current)
        } else {
            (current, &stage)
        };
        if identity(original)? != self.install.active
            || Some(&identity(replacement)?) != self.candidate_identity.as_ref()
        {
            return Err(io::Error::other(
                "The installed NDMS or its replacement changed",
            ));
        }
        renameat_with(CWD, &stage, CWD, current, RenameFlags::EXCHANGE)?;
        // The staging directory now owns the old app. Retain it for recovery.
        self.staging.disable_cleanup(!restoring);
        Ok(())
    }

    pub(crate) fn apply(&mut self) -> io::Result<PathBuf> {
        self.run("apply")?;
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if self.install.kind != Kind::Managed {
            self.swap(false)?;
        }
        Ok(self.install.executable(&self.manifest))
    }

    pub(crate) fn restore(&mut self) -> io::Result<()> {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if self.install.kind != Kind::Managed {
            return self.swap(true);
        }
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
        let size = asset.image.size;
        let cancel = Cancellation::default();
        let received = Arc::new(AtomicU64::new(0));
        let stop = cancel.clone();
        let progress = received.clone();
        let worker = std::thread::Builder::new()
            .name("NDMS update".into())
            .spawn(move || {
                let network = Network::default();
                let staging = install.staging()?;
                if stop.check().is_err() {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                #[cfg(windows)]
                let image = staging.path().join("NDMS-Update.exe");
                #[cfg(not(windows))]
                let image = if let Some(receipt) = &asset.receipt {
                    let mut bytes = Vec::new();
                    download(
                        receipt.open(&network)?,
                        &mut bytes,
                        receipt.size,
                        &stop,
                        &AtomicU64::new(0),
                    )?;
                    let report: Value = serde_json::from_slice(&bytes)?;
                    if ndms_catalog::sha256(&bytes) != receipt.digest
                        || report["sha256"].as_str() != Some(&asset.image.digest)
                    {
                        return Err(io::ErrorKind::InvalidData.into());
                    }
                    fs::write(staging.path().join("artifact.json"), bytes)?;
                    staging.path().join("update.dmg")
                } else {
                    staging.path().join("update.AppImage")
                };
                #[cfg(test)]
                let input: Box<dyn Read> = match fixture {
                    Some(path) => Box::new(File::open(path)?),
                    None => asset.image.open(&network)?,
                };
                #[cfg(not(test))]
                let input = asset.image.open(&network)?;
                download(input, File::create_new(&image)?, size, &stop, &progress)?;
                if stop.check().is_err() {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                #[cfg(windows)]
                let manifest = install.stage(&image, &asset.version, asset.pin())?;
                #[cfg(not(windows))]
                let manifest = install.run("unpack", &asset.version, asset.pin(), &image)?;
                if !checksum(&manifest) {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                let ready = Ready {
                    #[cfg(any(target_os = "linux", target_os = "macos"))]
                    candidate_identity: None,
                    install,
                    version: asset.version,
                    manifest,
                    staging,
                };
                #[cfg(windows)]
                fs::remove_file(image)?;
                #[cfg(not(windows))]
                if ready.candidate() != image {
                    fs::remove_file(image)?;
                }
                #[cfg(any(target_os = "linux", target_os = "macos"))]
                if ready.install.kind != Kind::Managed {
                    return Ok(Ready {
                        candidate_identity: Some(identity(&ready.candidate())?),
                        ..ready
                    });
                }
                Ok(ready)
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
pub(super) mod tests {
    use super::*;

    pub(in crate::settings::updates) fn open_an_asset(network: &Network) {
        let asset = asset(&"0".repeat(64), 1);
        let url = asset["browser_download_url"].as_str().unwrap().to_owned();
        let file = ReleaseFile {
            url,
            size: 1,
            digest: "0".repeat(64),
        };
        assert!(file.open(network).is_err());
    }

    #[cfg(target_os = "linux")]
    use crate::settings::updates::{Check, Updates, compare};

    fn asset(digest: &str, size: u64) -> Value {
        let name = format!(
            "NDMS-2.1.0-{}-unknown-linux-gnu.AppImage",
            std::env::consts::ARCH
        );
        serde_json::json!({
            "name": name,
            "browser_download_url": format!("https://github.com/geekjapan/NDMS/releases/download/v2.1.0/{name}"),
            "digest": format!("sha256:{digest}"), "size": size
        })
    }

    fn file(name: &str, digit: &str) -> Value {
        serde_json::json!({
            "name": name,
            "browser_download_url": format!("https://github.com/geekjapan/NDMS/releases/download/v2.1.0/{name}"),
            "digest": format!("sha256:{}",digit.repeat(64)), "size": 256,
        })
    }

    #[cfg(not(windows))]
    #[test]
    #[ignore = "requires the system Python verifier and its standard-library prerequisites; run explicitly"]
    fn bundled_verifier_imports_only_the_embedded_tools() {
        let scratch = update_dir(None).unwrap();
        let check = verifier()
            .current_dir(scratch.path())
            .arg("import hashlib, sqlite3, tomllib; hashlib.file_digest")
            .output()
            .expect("bundled verifier imports not run: could not start system Python");
        assert!(
            check.status.success(),
            "bundled verifier imports not run: Python prerequisites unavailable: {}",
            String::from_utf8_lossy(&check.stderr)
        );

        let tools = bundled_tools().unwrap();
        let output = verifier()
            .current_dir(tools.path())
            .arg(concat!(
                "import pathlib, sys\n",
                "tools = pathlib.Path(sys.argv[1]).resolve()\n",
                "sys.path.insert(0, str(tools))\n",
                "import inventory, native, package, source_build, source_crates, update, windows_setup\n",
                "for module in (inventory, native, package, source_build, source_crates, update, windows_setup):\n",
                "    assert pathlib.Path(module.__file__).resolve() == tools / (module.__name__ + '.py'), module.__file__\n",
            ))
            .arg(tools.path())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn f1964_windows_requires_one_setup_for_the_approved_target_and_version() {
        for arch in ["x86_64", "aarch64"] {
            let triple = format!("{arch}-pc-windows-msvc");
            let select = |items: &[Value]| Asset::for_target("v2.1.0", items, &triple);
            let name = format!("NDMS-2.1.0-{triple}-Setup.exe");
            let valid = file(&name, "d");
            let asset = select(std::slice::from_ref(&valid)).unwrap();
            assert!(asset.approved(&"D".repeat(64)));
            assert!(!asset.approved(&"a".repeat(64)));
            assert!(select(&[valid.clone(), valid.clone()]).is_none());
            for rejected in [
                name.replace(arch, "i686"),
                name.replace("2.1.0", "2.1.1"),
                name.replace("-Setup.exe", ".exe"),
                name.replace("msvc", "gnu"),
                name.replace("NDMS", "Nota"),
            ] {
                assert!(select(&[file(&rejected, "d")]).is_none());
            }
            for field in ["digest", "size", "browser_download_url"] {
                let mut missing = valid.clone();
                missing[field] = Value::Null;
                assert!(select(&[missing]).is_none());
            }
        }
    }

    #[test]
    fn f1964_dmg_requires_a_separately_pinned_receipt_for_the_release() {
        let triple = "aarch64-apple-darwin";
        let image = file("NDMS-2.1.0-aarch64-apple-darwin.dmg", "a");
        let select = |items: &[Value]| Asset::for_target("v2.1.0", items, triple);
        assert!(select(std::slice::from_ref(&image)).is_none());
        let offer = select(&[image, file("artifact.json", "b")]).unwrap();
        assert!(!offer.approved(&"a".repeat(64)));
        assert!(offer.approved(&"b".repeat(64)));
    }

    #[test]
    fn f2426_each_mac_takes_its_own_receipt_from_one_release() {
        let macs = [("aarch64-apple-darwin", "a"), ("x86_64-apple-darwin", "b")];
        let mut items = Vec::new();
        for (triple, digit) in macs {
            items.push(file(&format!("NDMS-2.1.0-{triple}.dmg"), "e"));
            items.push(file(&format!("NDMS-2.1.0-{triple}.artifact.json"), digit));
        }
        for (triple, digit) in macs {
            let offer = Asset::for_target("v2.1.0", &items, triple).unwrap();
            assert!(offer.approved(&digit.repeat(64)));
        }
        items.pop();
        assert!(Asset::for_target("v2.1.0", &items, macs[1].0).is_none());
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn f1964_swap_only_the_reviewed_bundle_and_restore_it_on_launch_failure() {
        let root = tempfile::tempdir().unwrap();
        let original = root.path().canonicalize().unwrap().join("NDMS.app");
        let exe = original.join("Contents/MacOS/ndms-desktop");
        fs::create_dir_all(exe.parent().unwrap()).unwrap();
        fs::create_dir(original.join("Contents/Resources")).unwrap();
        fs::write(&exe, b"current").unwrap();
        fs::write(original.join("Contents/Resources/package.json"), b"fixture").unwrap();
        let staging = tempfile::tempdir_in(root.path()).unwrap();
        let candidate = staging.path().join("NDMS.app");
        fs::create_dir(&candidate).unwrap();
        fs::write(candidate.join("new"), b"candidate").unwrap();
        let mut ready = Ready {
            install: Installation::bundle(&exe).unwrap(),
            version: "2.1.0".into(),
            manifest: String::new(),
            candidate_identity: Some(identity(&candidate).unwrap()),
            staging,
        };
        ready.swap(false).unwrap();
        assert_eq!(fs::read(original.join("new")).unwrap(), b"candidate");
        ready.swap(true).unwrap();
        assert_eq!(fs::read(&exe).unwrap(), b"current");
        fs::rename(&candidate, root.path().join("parked")).unwrap();
        fs::create_dir(&candidate).unwrap();
        assert!(ready.swap(false).is_err());
        assert_eq!(fs::read(exe).unwrap(), b"current");
    }

    #[test]
    fn f1964_select_only_one_matching_ndms_package_and_trusted_redirect() {
        let valid = asset(&"a".repeat(64), 128);
        let triple = format!("{}-unknown-linux-gnu", std::env::consts::ARCH);
        let selected = |items: &[Value]| Asset::for_target("v2.1.0", items, &triple);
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
    fn make_fixture(root: &Path, standalone: bool) -> (String, String) {
        let output = Command::new(PYTHON)
                .args(["-I", "-B", "-c", "import sys; sys.path.insert(0,sys.argv[1]); from test_managed import make_fixture; make_fixture(*sys.argv[2:4], standalone=sys.argv[4]=='true')"])
                .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/src/settings/updates"))
                .arg(root).arg(CURRENT).arg(standalone.to_string())
                .output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let line = String::from_utf8(output.stdout).unwrap();
        let (active, digest) = line.trim().split_once(' ').unwrap();
        (active.to_owned(), digest.to_owned())
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "requires Linux cc, Python 3.11+, readelf and squashfs-tools"]
    fn f1964_standalone_appimage_swaps_only_the_approved_copy_and_can_restore() {
        use std::os::unix::fs::{MetadataExt, symlink};
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path().canonicalize().unwrap();
        let (_, digest) = make_fixture(&root, true);
        let old = root.join("current.AppImage");
        let original = fs::read(&old).unwrap();
        let image = root.join("fixture.AppImage");
        let mount = root.join(CURRENT).join("NDMS.AppDir");
        let exe = mount.join("usr/bin/ndms-desktop");
        let link = root.join("linked.AppImage");
        symlink(&old, &link).unwrap();
        assert!(Installation::app_image(&exe, mount.clone(), link).is_none());
        assert!(Installation::app_image(&image, mount.clone(), old.clone()).is_none());
        let install = Installation::app_image(&exe, mount, old.clone()).unwrap();
        let offer =
            Asset::select("v2.1.0", &[asset(&digest, image.metadata().unwrap().len())]).unwrap();
        let job = Download::start(install, offer, &digest, Some(image.clone())).unwrap();
        let mut ready = job.worker.join().unwrap().unwrap();
        assert_eq!(
            ready.staging.path().metadata().unwrap().mode() & 0o777,
            0o700
        );
        assert_eq!(fs::read(&old).unwrap(), original);
        assert_eq!(ready.apply().unwrap(), old);
        assert_eq!(fs::read(&old).unwrap(), fs::read(&image).unwrap());
        assert_eq!(fs::read(ready.candidate()).unwrap(), original);
        ready.restore().unwrap();
        fs::write(ready.candidate(), b"changed").unwrap();
        assert!(ready.apply().is_err());
        assert_eq!(fs::read(&old).unwrap(), original);
    }

    #[cfg(target_os = "linux")]
    impl Updates {
        pub(crate) fn managed_fixture(&mut self, root: &Path) -> String {
            let (active, digest) = make_fixture(root, false);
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
                "assets":[asset(&digest, path.metadata().unwrap().len())],
            });
            self.outcome = Some(compare(release.to_string().as_bytes(), CURRENT));
            assert!(matches!(self.outcome, Some(Check::New(_))));
            self.fixture = Some(path);
            self.test_query = Some(|| panic!("unexpected release check"));
            digest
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
