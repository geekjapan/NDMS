// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::ffi::{CStr, CString, c_char};
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::{LazyLock, Mutex};

use super::{atomic_text, cached_string, data_directory, read_text};
use crate::{NotaResult, guarded};

const FORMATS: &[&CStr] = &[
    c"VST3",
    #[cfg(target_os = "macos")]
    c"AudioUnit",
    c"VST2",
];
const XML: &str = "plugins.xml";
const FAILED: &str = "scan-failed.txt";

#[derive(Clone)]
pub(super) struct Entry {
    pub(super) identifier: String,
    pub(super) name: String,
    format: String,
    vendor: String,
    category: String,
    pub(super) instrument: bool,
    xml: Option<String>,
}

#[derive(Default)]
struct Paths {
    selected: Vec<String>,
    removed: Vec<String>,
}

struct Catalog {
    directory: Option<PathBuf>,
    entries: Vec<Entry>,
    paths: BTreeMap<String, Paths>,
    failures: BTreeMap<String, String>,
}

static CATALOG: LazyLock<Mutex<Option<Catalog>>> = LazyLock::new(Default::default);

#[repr(C)]
pub struct NotaPluginCatalogEntry {
    identifier: *const c_char,
    name: *const c_char,
    format: *const c_char,
    vendor: *const c_char,
    category: *const c_char,
    is_instrument: i32,
}

const _: () = {
    use std::mem::{align_of, offset_of, size_of};
    let pointer = size_of::<*const c_char>();
    assert!(size_of::<NotaPluginCatalogEntry>() == 6 * pointer);
    assert!(align_of::<NotaPluginCatalogEntry>() == pointer);
    assert!(offset_of!(NotaPluginCatalogEntry, identifier) == 0);
    assert!(offset_of!(NotaPluginCatalogEntry, name) == pointer);
    assert!(offset_of!(NotaPluginCatalogEntry, format) == 2 * pointer);
    assert!(offset_of!(NotaPluginCatalogEntry, vendor) == 3 * pointer);
    assert!(offset_of!(NotaPluginCatalogEntry, category) == 4 * pointer);
    assert!(offset_of!(NotaPluginCatalogEntry, is_instrument) == 5 * pointer);
};

thread_local! {
    static ENTRIES: RefCell<[CString; 5]> = RefCell::new(Default::default());
}

impl Catalog {
    fn read(directory: Option<PathBuf>) -> Self {
        let mut entries: Vec<Entry> = Vec::new();
        let mut paths = BTreeMap::new();
        let mut failures = BTreeMap::new();
        if let Some(dir) = directory.as_deref() {
            if let Ok(Some(xml)) = read_text(dir, XML)
                && let Ok(document) = roxmltree::Document::parse(&xml)
                && document.root_element().has_tag_name("KNOWNPLUGINS")
            {
                for node in document
                    .root_element()
                    .children()
                    .filter(|node| node.has_tag_name("PLUGIN"))
                {
                    if let Some(entry) = Entry::from_xml(&xml, node) {
                        if let Some(existing) = entries
                            .iter_mut()
                            .find(|old| old.identifier == entry.identifier)
                        {
                            *existing = entry;
                        } else {
                            entries.push(entry);
                        }
                    }
                }
            }
            for format in ["VST3", "VST2"] {
                paths.insert(
                    format.to_owned(),
                    Paths {
                        selected: read_lines(dir, path_file(format, false)),
                        removed: read_lines(dir, path_file(format, true)),
                    },
                );
            }
            if let Ok(Some(text)) = read_text(dir, FAILED) {
                for line in text.lines() {
                    if let Some((stamp, id)) = line.split_once('\t')
                        && !id.is_empty()
                        && (stamp.parse::<u64>().is_ok()
                            || (stamp.len() == 64
                                && stamp.bytes().all(|byte| byte.is_ascii_hexdigit())))
                    {
                        failures.insert(id.to_owned(), stamp.to_owned());
                    }
                }
            }
        }
        Self {
            directory,
            entries,
            paths,
            failures,
        }
    }

    fn upsert(&mut self, entry: Entry) {
        if let Some(existing) = self
            .entries
            .iter_mut()
            .find(|old| old.identifier == entry.identifier)
        {
            *existing = entry;
        } else {
            self.entries.push(entry);
        }
    }

    fn save(&self) -> std::io::Result<()> {
        let Some(dir) = self.directory.as_deref() else {
            return Ok(());
        };
        let mut xml = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<KNOWNPLUGINS>\n");
        for entry in &self.entries {
            if let Some(stored) = &entry.xml {
                xml.push_str(stored);
                xml.push('\n');
            }
        }
        xml.push_str("</KNOWNPLUGINS>\n");
        atomic_text(dir, XML, &xml)?;
        let failures = self
            .failures
            .iter()
            .map(|(name, stamp)| format!("{stamp}\t{name}\n"))
            .collect::<String>();
        atomic_text(dir, FAILED, &failures)
    }

    fn visible_paths(&self, format: &str) -> Vec<String> {
        let current = self.paths.get(format);
        let mut paths = current.map_or_else(Vec::new, |current| current.selected.clone());
        for path in default_paths(format) {
            if !paths.contains(&path)
                && current.is_none_or(|current| !current.removed.contains(&path))
            {
                paths.push(path);
            }
        }
        paths
    }

    fn update_paths<T>(
        &mut self,
        format: &str,
        op: impl FnOnce(&mut Paths) -> Option<T>,
    ) -> Option<T> {
        if !is_file_based(format) {
            return None;
        }
        let old = self.paths.get(format);
        let mut next = Paths {
            selected: old.map_or_else(Vec::new, |old| old.selected.clone()),
            removed: old.map_or_else(Vec::new, |old| old.removed.clone()),
        };
        let result = op(&mut next)?;
        if let Some(dir) = self.directory.as_deref() {
            atomic_text(dir, path_file(format, false), &lines(&next.selected)).ok()?;
            atomic_text(dir, path_file(format, true), &lines(&next.removed)).ok()?;
        }
        self.paths.insert(format.to_owned(), next);
        Some(result)
    }
}

fn catalog_text(text: &str) -> bool {
    !text.is_empty()
        && !text
            .chars()
            .any(|ch| ch.is_control() || matches!(ch, '\u{fffe}' | '\u{ffff}'))
}

fn vendor_name(descriptor: &ndms_plugins::PluginDescriptor) -> &str {
    if descriptor.id == ndms_plugins::PluginId::AppleLowPass {
        return "Apple";
    }
    descriptor
        .vendor
        .as_deref()
        .filter(|name| catalog_text(name))
        .unwrap_or_default()
}

impl Entry {
    fn from_xml(text: &str, node: roxmltree::Node<'_, '_>) -> Option<Self> {
        let attr = |name| node.attribute(name).unwrap_or_default();
        let name = attr("name").to_owned();
        let format = attr("format");
        if name.is_empty() || format.is_empty() {
            return None;
        }
        let identifier = if attr("notaId").is_empty() {
            let parse_hex = |key| u32::from_str_radix(attr(key), 16).unwrap_or(0);
            let uid = parse_hex("uniqueId");
            let uid = if uid == 0 { parse_hex("uid") } else { uid };
            let hash = attr("file").chars().fold(0_u32, |hash, ch| {
                hash.wrapping_mul(31).wrapping_add(ch as u32)
            });
            format!("{format}-{name}-{hash:x}-{uid:x}")
        } else {
            attr("notaId").to_owned()
        };
        Some(Self {
            identifier,
            name,
            format: if format == "VST" { "VST2" } else { format }.to_owned(),
            vendor: attr("manufacturer").to_owned(),
            category: attr("category").to_owned(),
            instrument: attr("isInstrument")
                .parse::<i32>()
                .is_ok_and(|value| value != 0),
            xml: Some(text.get(node.range())?.to_owned()),
        })
    }

    fn scanned(descriptor: ndms_plugins::PluginDescriptor, binary: Option<&Path>) -> Self {
        use ndms_plugins::PluginId;
        let format = match descriptor.id {
            PluginId::AppleLowPass | PluginId::AuEffect(_) | PluginId::AuInstrument { .. } => {
                "AudioUnit"
            }
            PluginId::Vst2(_) => "VST2",
            PluginId::Vst3(_) => "VST3",
        };
        let vendor = vendor_name(&descriptor).to_owned();
        let identifier = descriptor.id.to_string();
        let name = descriptor.name;
        let instrument = descriptor.instrument;
        let category = if instrument { "Instrument" } else { "Effect" };
        let path = binary.and_then(Path::to_str).unwrap_or("");
        let xml = format!(
            "<PLUGIN name=\"{}\" format=\"{format}\" manufacturer=\"{}\" category=\"{category}\" isInstrument=\"{}\" notaId=\"{}\" version=\"{}\" file=\"{}\"/>",
            escape(&name),
            escape(&vendor),
            i32::from(instrument),
            escape(&identifier),
            descriptor.version,
            escape(path),
        );
        Self {
            identifier,
            name,
            format: format.to_owned(),
            vendor,
            category: category.into(),
            instrument,
            xml: Some(xml),
        }
    }
}

#[test]
fn scanned_vendor_round_trips_as_an_xml_attribute_without_changing_identity() {
    use ndms_plugins::{PluginDescriptor, PluginId};
    for (vendor, expected) in [
        (Some("Studio & \"音\" <A>"), "Studio & \"音\" <A>"),
        (Some("bad\0name"), ""),
        (None, ""),
    ] {
        let descriptor = PluginDescriptor {
            sidechain: None,
            instrument: false,
            id: PluginId::Vst2(42),
            name: "Gain".into(),
            vendor: vendor.map(str::to_owned),
            category: None,
            version: 1,
        };
        let entry = Entry::scanned(descriptor, None);
        assert_eq!(entry.vendor, expected);
        let text = entry.xml.unwrap();
        let doc = roxmltree::Document::parse(&text).unwrap();
        let restored = Entry::from_xml(&text, doc.root_element()).unwrap();
        assert_eq!(restored.vendor, expected);
        assert_eq!(restored.identifier, entry.identifier);
    }
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn read_lines(directory: &Path, file: &str) -> Vec<String> {
    let text = read_text(directory, file)
        .ok()
        .flatten()
        .unwrap_or_default();
    let mut result = Vec::new();
    for line in text
        .lines()
        .map(str::trim_ascii)
        .filter(|line| !line.is_empty())
    {
        if !result.iter().any(|existing| existing == line) {
            result.push(line.to_owned());
        }
    }
    result
}

fn lines(entries: &[String]) -> String {
    entries
        .iter()
        .flat_map(|entry| [entry.as_str(), "\n"])
        .collect()
}

fn path_file(format: &str, removed: bool) -> &'static str {
    match (format, removed) {
        ("VST3", false) => "scanpaths.txt",
        ("VST3", true) => "scanpaths-removed.txt",
        ("VST2", false) => "scanpaths-vst2.txt",
        ("VST2", true) => "scanpaths-vst2-removed.txt",
        _ => unreachable!("known file-based format"),
    }
}

fn is_file_based(format: &str) -> bool {
    matches!(format, "VST2" | "VST3")
}

fn default_paths(format: &str) -> Vec<String> {
    let suffix = match format {
        "VST2" => "VST",
        "VST3" => "VST3",
        _ => return Vec::new(),
    };
    #[cfg(target_os = "macos")]
    let paths = {
        let base = PathBuf::from("Library")
            .join("Audio")
            .join("Plug-Ins")
            .join(suffix);
        let mut paths = vec![Path::new("/").join(&base)];
        if let Some(home) = std::env::var_os("HOME").filter(|home| !home.is_empty()) {
            paths.insert(0, PathBuf::from(home).join(base));
        }
        paths
    };
    #[cfg(target_os = "linux")]
    let paths = {
        let suffix = suffix.to_ascii_lowercase();
        let mut paths = vec![
            Path::new("/usr/local/lib").join(&suffix),
            Path::new("/usr/lib").join(&suffix),
        ];
        if let Some(home) = std::env::var_os("HOME").filter(|home| !home.is_empty()) {
            paths.insert(0, PathBuf::from(home).join(format!(".{suffix}")));
        }
        paths
    };
    #[cfg(windows)]
    let paths = windows_defaults(suffix);
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    let paths: Vec<PathBuf> = {
        let _ = suffix;
        Vec::new()
    };
    paths
        .into_iter()
        .filter_map(|path| path.into_os_string().into_string().ok())
        .collect()
}

#[cfg(windows)]
fn windows_defaults(suffix: &str) -> Vec<PathBuf> {
    let folder = |name: &str| {
        std::env::var_os(name)
            .map(PathBuf::from)
            .filter(|root| root.is_absolute())
    };
    let mut paths = Vec::new();
    if suffix == "VST3" {
        if let Some(local) = folder("LOCALAPPDATA") {
            paths.push(local.join(r"Programs\Common\VST3"));
        }
        if let Some(common) = folder("CommonProgramFiles") {
            paths.push(common.join("VST3"));
        }
    } else {
        let mut add = |path| {
            if !paths.contains(&path) {
                paths.push(path);
            }
        };
        if let Some(location) = vst2_registry_path() {
            add(location);
        }
        if let Some(programs) = folder("ProgramFiles") {
            add(programs.join(r"Steinberg\VstPlugins"));
            add(programs.join("VstPlugins"));
        }
        if let Some(common) = folder("CommonProgramFiles") {
            add(common.join("VST2"));
        }
    }
    paths
}

#[cfg(windows)]
fn vst2_registry_path() -> Option<PathBuf> {
    use std::{os::windows::ffi::OsStringExt, ptr::null_mut};
    use windows_sys::{Win32::System::Registry::*, core::w};
    let mut value = [0u16; 1024];
    let mut bytes = std::mem::size_of_val(&value) as u32;
    // SAFETY: only a string is accepted and the writable byte count matches value.
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!("SOFTWARE\\VST"),
            w!("VSTPluginsPath"),
            RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ | RRF_NOEXPAND,
            null_mut(),
            value.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    if status != 0 {
        return None;
    }
    let len = value.iter().position(|&c| c == 0)?;
    (len > 0).then(|| PathBuf::from(std::ffi::OsString::from_wide(&value[..len])))
}

fn catalog<T>(op: impl FnOnce(&mut Catalog) -> T) -> Option<T> {
    let directory = data_directory();
    let mut state = CATALOG.lock().ok()?;
    if state
        .as_ref()
        .is_none_or(|state| state.directory != directory)
    {
        *state = Some(Catalog::read(directory));
    }
    Some(op(state.as_mut().expect("catalog initialized")))
}

#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
pub(super) fn remember_verified_binary(
    descriptor: &ndms_plugins::PluginDescriptor,
) -> Result<(), NotaResult> {
    let format = match descriptor.id {
        ndms_plugins::PluginId::AuEffect(_) if !descriptor.instrument => "AudioUnit",
        ndms_plugins::PluginId::Vst2(_) => "VST2",
        ndms_plugins::PluginId::Vst3(_) => "VST3",
        _ => return Err(NotaResult::InvalidArg),
    };
    let identifier = descriptor.id.to_string();
    catalog(|state| {
        if let Some(current) = state
            .entries
            .iter()
            .position(|entry| entry.identifier == identifier)
        {
            let entry = &mut state.entries[current];
            entry.instrument = descriptor.instrument;
            return;
        }
        state.entries.push(Entry {
            identifier,
            name: descriptor.name.clone(),
            format: format.into(),
            vendor: vendor_name(descriptor).to_owned(),
            category: if descriptor.instrument {
                "Instrument"
            } else {
                "Effect"
            }
            .into(),
            instrument: descriptor.instrument,
            xml: None,
        });
    })
    .ok_or(NotaResult::Unknown)
}

pub(super) fn entry(index: i32) -> Option<Entry> {
    let index = usize::try_from(index).ok()?;
    catalog(|state| state.entries.get(index).cloned()).flatten()
}

unsafe fn utf8<'a>(ptr: *const c_char) -> Option<&'a str> {
    if ptr.is_null() {
        return None;
    }
    unsafe { CStr::from_ptr(ptr) }.to_str().ok()
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_pluginhost_plugin_count() -> i32 {
    guarded(0, || {
        catalog(|state| i32::try_from(state.entries.len()).unwrap_or(i32::MAX)).unwrap_or(0)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_pluginhost_plugin_desc(index: i32) -> *const c_char {
    guarded(ptr::null(), || {
        entry(index).map_or(ptr::null(), |entry| {
            cached_string(&format!(
                "{} | {} | {} | {}",
                entry.name,
                entry.format,
                if entry.instrument { "inst" } else { "fx" },
                entry.vendor
            ))
        })
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_pluginhost_plugin_id(index: i32) -> *const c_char {
    guarded(ptr::null(), || {
        entry(index).map_or(ptr::null(), |entry| cached_string(&entry.identifier))
    })
}

/// # Safety
/// A non-null `out` must be writable and aligned for one catalog entry.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_pluginhost_plugin_entry(
    index: i32,
    out: *mut NotaPluginCatalogEntry,
) -> NotaResult {
    guarded(NotaResult::Unknown, || {
        if out.is_null() || !out.is_aligned() {
            return NotaResult::InvalidArg;
        }
        let Some(entry) = entry(index) else {
            unsafe {
                out.write(NotaPluginCatalogEntry {
                    identifier: ptr::null(),
                    name: ptr::null(),
                    format: ptr::null(),
                    vendor: ptr::null(),
                    category: ptr::null(),
                    is_instrument: 0,
                })
            };
            return NotaResult::InvalidArg;
        };
        ENTRIES.with(|values| {
            let mut values = values.borrow_mut();
            *values = [
                entry.identifier,
                entry.name,
                entry.format,
                entry.vendor,
                entry.category,
            ]
            .map(|value| CString::new(value).unwrap_or_default());
            unsafe {
                out.write(NotaPluginCatalogEntry {
                    identifier: values[0].as_ptr(),
                    name: values[1].as_ptr(),
                    format: values[2].as_ptr(),
                    vendor: values[3].as_ptr(),
                    category: values[4].as_ptr(),
                    is_instrument: i32::from(entry.instrument),
                })
            };
        });
        NotaResult::Ok
    })
}

/// # Safety
/// A non-null `id` must point to a NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_pluginhost_index_of_id(id: *const c_char) -> i32 {
    guarded(-1, || {
        let Some(id) = (unsafe { utf8(id) }) else {
            return -1;
        };
        catalog(|state| {
            state
                .entries
                .iter()
                .position(|entry| entry.identifier == id)
        })
        .flatten()
        .and_then(|index| i32::try_from(index).ok())
        .unwrap_or(-1)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_pluginhost_scan_failed_count() -> i32 {
    guarded(0, || {
        catalog(|state| i32::try_from(state.failures.len()).unwrap_or(i32::MAX)).unwrap_or(0)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_pluginhost_format_count() -> i32 {
    FORMATS.len() as i32
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_pluginhost_format_id(index: i32) -> *const c_char {
    usize::try_from(index)
        .ok()
        .and_then(|index| FORMATS.get(index))
        .map_or(ptr::null(), |id| id.as_ptr())
}

/// # Safety
/// A non-null `format` must point to a NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_pluginhost_format_display_name(
    format: *const c_char,
) -> *const c_char {
    match unsafe { utf8(format) } {
        #[cfg(target_os = "macos")]
        Some("AudioUnit") => c"Audio Unit".as_ptr(),
        Some("VST2") => c"VST2".as_ptr(),
        Some("VST3") => c"VST3".as_ptr(),
        _ => ptr::null(),
    }
}

/// # Safety
/// A non-null `format` must point to a NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_pluginhost_format_is_file_based(format: *const c_char) -> i32 {
    i32::from(unsafe { utf8(format) }.is_some_and(is_file_based))
}

/// # Safety
/// A non-null `format` must point to a NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_pluginhost_default_scan_path_count(format: *const c_char) -> i32 {
    guarded(0, || {
        unsafe { utf8(format) }.map_or(0, |format| default_paths(format).len() as i32)
    })
}

/// # Safety
/// A non-null `format` must point to a NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_pluginhost_default_scan_path(
    format: *const c_char,
    index: i32,
) -> *const c_char {
    guarded(ptr::null(), || {
        let path = (|| {
            default_paths(unsafe { utf8(format)? })
                .into_iter()
                .nth(usize::try_from(index).ok()?)
        })();
        path.as_deref().map_or(ptr::null(), cached_string)
    })
}

fn path_count(format: &str) -> i32 {
    guarded(0, || {
        catalog(|state| state.visible_paths(format).len() as i32).unwrap_or(0)
    })
}

fn path_at(format: &str, index: i32) -> *const c_char {
    guarded(ptr::null(), || {
        let path = catalog(|state| state.visible_paths(format))
            .and_then(|paths| paths.into_iter().nth(usize::try_from(index).ok()?));
        path.as_deref().map_or(ptr::null(), cached_string)
    })
}

fn add_path(format: &str, path: &str) -> NotaResult {
    guarded(NotaResult::InvalidArg, || {
        if path.is_empty() || path.contains(['\r', '\n', '\t']) {
            return NotaResult::InvalidArg;
        }
        catalog(|state| {
            state.update_paths(format, |paths| {
                paths.removed.retain(|removed| removed != path);
                if !paths.selected.iter().any(|existing| existing == path) {
                    paths.selected.push(path.to_owned());
                }
                Some(())
            })
        })
        .flatten()
        .map_or(NotaResult::InvalidArg, |()| NotaResult::Ok)
    })
}

fn remove_path(format: &str, index: i32) -> NotaResult {
    guarded(NotaResult::InvalidArg, || {
        catalog(|state| {
            let selected = state
                .visible_paths(format)
                .into_iter()
                .nth(usize::try_from(index).ok()?)?;
            state.update_paths(format, |paths| {
                paths.selected.retain(|path| *path != selected);
                if !paths.removed.contains(&selected) {
                    paths.removed.push(selected);
                }
                Some(())
            })
        })
        .flatten()
        .map_or(NotaResult::InvalidArg, |()| NotaResult::Ok)
    })
}

fn removed(format: &str, path: &str) -> i32 {
    guarded(0, || {
        i32::from(
            catalog(|state| {
                state
                    .paths
                    .get(format)
                    .is_some_and(|paths| paths.removed.iter().any(|p| p == path))
            })
            .unwrap_or(false),
        )
    })
}

/// # Safety
/// A non-null `format` must point to a NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_pluginhost_restore_default_scan_paths(format: *const c_char) -> i32 {
    guarded(0, || {
        let Some(format) = (unsafe { utf8(format) }) else {
            return 0;
        };
        let defaults = default_paths(format);
        if defaults.is_empty() {
            return 0;
        }
        catalog(|state| {
            state.update_paths(format, |paths| {
                let before = paths.removed.len();
                paths.removed.retain(|removed| !defaults.contains(removed));
                for path in defaults {
                    if !paths.selected.contains(&path) {
                        paths.selected.push(path);
                    }
                }
                Some((before - paths.removed.len()) as i32)
            })
        })
        .flatten()
        .unwrap_or(0)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_pluginhost_scan_path_count() -> i32 {
    path_count("VST3")
}
#[unsafe(no_mangle)]
pub extern "C" fn nota_pluginhost_scan_path(index: i32) -> *const c_char {
    path_at("VST3", index)
}
#[unsafe(no_mangle)]
pub extern "C" fn nota_pluginhost_remove_scan_path(index: i32) -> NotaResult {
    remove_path("VST3", index)
}

/// # Safety
/// A non-null `path` must point to a NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_pluginhost_add_scan_path(path: *const c_char) -> NotaResult {
    unsafe { utf8(path) }.map_or(NotaResult::InvalidArg, |path| {
        if path.is_empty() {
            NotaResult::Ok
        } else {
            add_path("VST3", path)
        }
    })
}

/// # Safety
/// A non-null `path` must point to a NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_pluginhost_is_scan_path_removed(path: *const c_char) -> i32 {
    unsafe { utf8(path) }.map_or(0, |path| removed("VST3", path))
}

/// # Safety
/// Non-null pointers must point to NUL-terminated strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_pluginhost_add_scan_path_for(
    format: *const c_char,
    path: *const c_char,
) -> NotaResult {
    unsafe { utf8(format).zip(utf8(path)) }.map_or(NotaResult::InvalidArg, |(format, path)| {
        add_path(format, path)
    })
}

/// # Safety
/// A non-null `format` must point to a NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_pluginhost_remove_scan_path_for(
    format: *const c_char,
    index: i32,
) -> NotaResult {
    unsafe { utf8(format) }.map_or(NotaResult::InvalidArg, |format| remove_path(format, index))
}

/// # Safety
/// A non-null `format` must point to a NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_pluginhost_scan_path_count_for(format: *const c_char) -> i32 {
    unsafe { utf8(format) }.map_or(0, path_count)
}

/// # Safety
/// A non-null `format` must point to a NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_pluginhost_scan_path_for(
    format: *const c_char,
    index: i32,
) -> *const c_char {
    unsafe { utf8(format) }.map_or(ptr::null(), |format| path_at(format, index))
}

/// # Safety
/// Non-null pointers must point to NUL-terminated strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_pluginhost_is_scan_path_removed_for(
    format: *const c_char,
    path: *const c_char,
) -> i32 {
    unsafe { utf8(format).zip(utf8(path)) }.map_or(0, |(format, path)| removed(format, path))
}

#[cfg(any(
    target_os = "linux",
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
mod portable_scan;

#[cfg(any(
    target_os = "macos",
    target_os = "linux",
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
mod scanner {
    use super::*;

    #[cfg(target_os = "macos")]
    const APPROVED_AU_SCAN: &str = "au:aufx:lpas:appl";

    #[derive(Default)]
    pub(super) struct Progress {
        running: bool,
        pub(super) done: i32,
        pub(super) total: i32,
        pub(super) current: String,
    }

    #[cfg(target_os = "macos")]
    static SCANNER: Mutex<()> = Mutex::new(());
    pub(super) static PROGRESS: LazyLock<Mutex<Progress>> = LazyLock::new(Default::default);

    pub(super) struct ScanRun;

    impl ScanRun {
        pub(super) fn begin() -> Self {
            if let Ok(mut progress) = PROGRESS.lock() {
                *progress = Progress {
                    running: true,
                    ..Progress::default()
                };
            }
            Self
        }
    }

    impl Drop for ScanRun {
        fn drop(&mut self) {
            if let Ok(mut progress) = PROGRESS.lock() {
                progress.running = false;
                progress.current.clear();
            }
        }
    }

    #[cfg(target_os = "macos")]
    fn verified_worker(reference: &str) -> Option<PathBuf> {
        let path = Path::new(reference);
        if !path.is_absolute() || path.file_name()? != "ndms-plugin-scan" {
            return None;
        }
        let real = path.canonicalize().ok()?;
        (real.file_name()? == "ndms-plugin-scan" && real.is_file()).then_some(real)
    }

    #[cfg(target_os = "macos")]
    fn run(worker: &Path, retry_failed: bool) -> Option<i32> {
        let _serialized = SCANNER.lock().ok()?;
        let _scan = ScanRun::begin();
        let (directory, remembered) = catalog(|state| {
            (
                state.directory.clone(),
                state.failures.contains_key(APPROVED_AU_SCAN),
            )
        })?;
        if remembered && !retry_failed {
            return catalog(|state| state.entries.len() as i32);
        }
        if let Ok(mut progress) = PROGRESS.lock() {
            progress.total = 1;
        }
        let result = ndms_plugins::scan(worker, std::time::Duration::from_secs(30));
        let success = result.is_ok();
        let len = catalog(|state| {
            if state.directory != directory {
                return None;
            }
            if let Ok(plugins) = result {
                state.failures.remove(APPROVED_AU_SCAN);
                for plugin in plugins {
                    if plugin.id != ndms_plugins::PluginId::AppleLowPass {
                        continue;
                    }
                    state.upsert(Entry::scanned(plugin, None));
                }
            } else {
                state
                    .failures
                    .insert(APPROVED_AU_SCAN.to_owned(), "0".into());
            }
            state.save().ok()?;
            i32::try_from(state.entries.len()).ok()
        })
        .flatten();
        if let Ok(mut progress) = PROGRESS.lock() {
            progress.done = 1;
        }
        if let Some(directory) = directory {
            let message = if success {
                "ok\tAULowpass\n"
            } else {
                "failed\tAULowpass\n"
            };
            let _ = atomic_text(&directory.join("logs"), "plugin-scan.log", message);
        }
        if success { len } else { None }
    }

    fn scan_input(worker: *const c_char, only_directory: *const c_char, flags: i32) -> i32 {
        let Some(worker) = (unsafe { utf8(worker) }) else {
            return -1;
        };
        let directory = if only_directory.is_null() {
            ""
        } else if let Some(directory) = unsafe { utf8(only_directory) } {
            directory
        } else {
            return -1;
        };
        #[cfg(target_os = "macos")]
        {
            // The old C ABI has no per-artifact approval handle for a native plugin binary.
            if !directory.is_empty() {
                return -1;
            }
            let Some(worker) = verified_worker(worker) else {
                return -1;
            };
            guarded(-3, || run(&worker, flags & 1 != 0).unwrap_or(-1))
        }
        #[cfg(any(
            target_os = "linux",
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        guarded(-3, || {
            portable_scan::run(Path::new(worker), Path::new(directory), flags & 1 != 0)
                .unwrap_or(-1)
        })
    }

    /// # Safety
    /// A non-null worker pointer must point to a NUL-terminated string.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn nota_pluginhost_scan(worker: *const c_char) -> i32 {
        scan_input(worker, ptr::null(), 0)
    }

    /// # Safety
    /// Non-null pointers must point to NUL-terminated strings.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn nota_pluginhost_scan_ex(
        worker: *const c_char,
        directory: *const c_char,
        flags: i32,
    ) -> i32 {
        scan_input(worker, directory, flags)
    }

    /// # Safety
    /// Each non-null output must be aligned and writable for one i32.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn nota_pluginhost_scan_progress(done: *mut i32, total: *mut i32) -> i32 {
        guarded(0, || {
            let Ok(progress) = PROGRESS.lock() else {
                return 0;
            };
            if !done.is_null() && done.is_aligned() {
                unsafe { done.write(progress.done) };
            }
            if !total.is_null() && total.is_aligned() {
                unsafe { total.write(progress.total) };
            }
            i32::from(progress.running)
        })
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn nota_pluginhost_scan_current() -> *const c_char {
        guarded(c"".as_ptr(), || {
            PROGRESS
                .lock()
                .map_or(c"".as_ptr(), |progress| cached_string(&progress.current))
        })
    }
}
