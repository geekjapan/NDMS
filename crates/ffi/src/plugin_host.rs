// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::ffi::{CString, c_char};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

use crate::guarded;

mod catalog;
pub(crate) mod device;
mod parameter;
#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
pub(crate) mod rack_editor;
#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
mod rack_instrument;
#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
mod runtime;
#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
pub(crate) use device::normalized as normalized_stock_value;
#[cfg(target_os = "macos")]
pub(crate) use runtime::stock_diagnostic_host;
#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
pub(crate) use runtime::{Runtime, copy_effect_state};

#[cfg(any(
    test,
    target_os = "linux",
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
pub(crate) use rack_instrument::rack_diagnostic_host;

#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
pub(crate) fn catalog_rack_effect(index: i32) -> Option<ndms_plugins::PluginId> {
    let entry = catalog::entry(index)?;
    (!entry.instrument).then_some(())?;
    entry.identifier.parse().ok()
}

#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
pub(crate) fn catalog_rack_instrument(index: i32) -> Option<ndms_plugins::PluginId> {
    let entry = catalog::entry(index)?;
    entry.instrument.then_some(())?;
    entry.identifier.parse().ok()
}

const LOADING_FILE: &str = "plugin-loading.txt";
const FROZEN_FILE: &str = "plugins-froze-nota.txt";
const MAX_SETTINGS_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Default)]
struct Autoload {
    depth: usize,
    recovered: Option<Frozen>,
}

struct Frozen {
    directory: Option<PathBuf>,
    identifiers: BTreeSet<String>,
    notice: Option<String>,
}

static AUTOLOAD: LazyLock<Mutex<Autoload>> = LazyLock::new(Default::default);

thread_local! {
    static STRING: RefCell<CString> = RefCell::new(CString::default());
}

fn data_directory() -> Option<PathBuf> {
    let configured = crate::DATA_DIR.lock().ok()?.clone();
    let configured = configured
        .as_deref()
        .and_then(|path| path.to_str().ok())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("NOTA_DATA_DIR").map(PathBuf::from));
    configured
        .filter(|path| !path.as_os_str().is_empty())
        .and_then(|path| std::path::absolute(path).ok())
}

fn read_text(directory: &Path, name: &str) -> io::Result<Option<String>> {
    let path = directory.join(name);
    let metadata = match fs::symlink_metadata(&path) {
        Ok(metadata) if metadata.is_file() => metadata,
        Ok(_) => return Err(io::Error::from(io::ErrorKind::InvalidData)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if metadata.len() > MAX_SETTINGS_BYTES {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    let file = File::open(&path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let opened = file.metadata()?;
        if (opened.dev(), opened.ino()) != (metadata.dev(), metadata.ino()) {
            return Err(io::Error::from(io::ErrorKind::InvalidData));
        }
    }
    let mut text = String::new();
    file.take(MAX_SETTINGS_BYTES + 1)
        .read_to_string(&mut text)?;
    if text.len() as u64 > MAX_SETTINGS_BYTES || text.contains('\0') {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    Ok(Some(text))
}

fn atomic_text(directory: &Path, name: &str, text: &str) -> io::Result<()> {
    if text.len() as u64 > MAX_SETTINGS_BYTES {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    }
    fs::create_dir_all(directory)?;
    let mut staged = tempfile::NamedTempFile::new_in(directory)?;
    staged.write_all(text.as_bytes())?;
    staged.as_file().sync_all()?;
    staged.persist(directory.join(name))?;
    Ok(())
}

impl Autoload {
    fn recovered(&mut self) -> &mut Frozen {
        let directory = data_directory();
        if self
            .recovered
            .as_ref()
            .is_none_or(|loaded| loaded.directory != directory)
        {
            self.recovered = Some(Frozen::read(directory));
        }
        self.recovered
            .as_mut()
            .expect("autoload state is initialized")
    }

    fn change_scope(&mut self, on: bool) {
        if on {
            self.recovered();
            self.depth = self.depth.saturating_add(1);
        } else {
            self.depth = self.depth.saturating_sub(1);
        }
    }

    fn blocked(&mut self, identifier: &str) -> bool {
        self.depth != 0 && self.recovered().identifiers.contains(identifier)
    }
}

impl Frozen {
    fn read(directory: Option<PathBuf>) -> Self {
        let mut result = Self {
            directory,
            identifiers: BTreeSet::new(),
            notice: None,
        };
        let Some(directory) = &result.directory else {
            return result;
        };
        let frozen_file = read_text(directory, FROZEN_FILE);
        if let Ok(Some(text)) = &frozen_file {
            result.identifiers.extend(
                text.lines()
                    .map(str::trim_ascii)
                    .filter(|line| !line.is_empty())
                    .map(str::to_owned),
            );
        }
        if let Ok(Some(record)) = read_text(directory, LOADING_FILE) {
            let mut lines = record.lines().map(str::trim_ascii);
            if let Some(identifier) = lines.next().filter(|line| !line.is_empty()) {
                result.identifiers.insert(identifier.to_owned());
                result.notice = Some(
                    lines
                        .next()
                        .filter(|line| !line.is_empty())
                        .unwrap_or(identifier)
                        .to_owned(),
                );
                let updated: String = result
                    .identifiers
                    .iter()
                    .flat_map(|id| [id.as_str(), "\n"])
                    .collect();
                if frozen_file.is_ok()
                    && atomic_text(directory, FROZEN_FILE, &updated).is_ok()
                    && read_text(directory, LOADING_FILE)
                        .is_ok_and(|current| current.as_deref() == Some(&record))
                {
                    let _ = fs::remove_file(directory.join(LOADING_FILE));
                }
            }
        }
        result
    }
}

fn cached_string(value: &str) -> *const c_char {
    STRING.with(|buffer| {
        let mut buffer = buffer.borrow_mut();
        *buffer = CString::new(value).unwrap_or_default();
        buffer.as_ptr()
    })
}

pub(crate) fn autoload_blocked(identifier: &str) -> bool {
    AUTOLOAD
        .lock()
        .map_or(true, |mut state| state.blocked(identifier))
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_pluginhost_autoload_scope(on: i32) {
    guarded((), || {
        if let Ok(mut state) = AUTOLOAD.lock() {
            state.change_scope(on != 0);
        }
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_pluginhost_frozen_notice() -> *const c_char {
    guarded(c"".as_ptr(), || {
        let notice = AUTOLOAD
            .lock()
            .ok()
            .and_then(|mut state| state.recovered().notice.take())
            .unwrap_or_default();
        cached_string(&notice)
    })
}

// Editors have worker-owned loops. Only the Linux diagnostic window belongs to this process.
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
#[unsafe(no_mangle)]
pub extern "C" fn nota_pluginhost_pump() -> i32 {
    #[cfg(target_os = "linux")]
    return guarded(0, crate::plugin_editor::pump);
    #[cfg(not(target_os = "linux"))]
    0
}
