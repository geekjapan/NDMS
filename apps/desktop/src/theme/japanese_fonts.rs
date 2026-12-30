// SPDX-License-Identifier: AGPL-3.0-only

use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use eframe::egui::{
    Color32, FontData, FontDefinitions, FontFamily, FontId,
    epaint::{AlphaFromCoverage, text::Fonts},
};

const FALLBACK: &str = "system-japanese";
const SAMPLE: &str = "日本語設定ひらがなカタカナ、。";
/// Signs of the manual that neither the bundled nor the Japanese faces draw. Nota finds a face for
/// them among the installed ones.
const SYMBOL_FALLBACK: &str = "system-symbols";
const SYMBOLS: &str = "⌥⌫⌦⋮";

#[cfg(all(not(test), any(target_os = "linux", target_os = "windows")))]
pub(super) fn add_installed(fonts: &mut FontDefinitions) {
    static INSTALLED: std::sync::OnceLock<[Option<Arc<FontData>>; 2]> = std::sync::OnceLock::new();
    let installed = INSTALLED.get_or_init(|| {
        [
            select(installed_candidates(&JAPANESE_FACES), SAMPLE),
            select(installed_candidates(&SYMBOL_FACES), SYMBOLS),
        ]
    });
    for (name, data) in [FALLBACK, SYMBOL_FALLBACK].into_iter().zip(installed) {
        if let Some(data) = data {
            // Borrow the cached file so egui does not copy its bytes for each context.
            let mut fallback = FontData::from_static(data.font.as_ref());
            fallback.index = data.index;
            add_fallback(fonts, name, Arc::new(fallback));
        }
    }
}

fn add_fallback(fonts: &mut FontDefinitions, name: &str, data: Arc<FontData>) {
    fonts.font_data.insert(name.into(), data);
    for family in [
        FontFamily::Proportional,
        super::display_family(),
        FontFamily::Monospace,
    ] {
        fonts.families.entry(family).or_default().push(name.into());
    }
}

#[cfg(all(windows, not(test)))]
const JAPANESE_FACES: [&str; 4] = ["YuGothR.ttc", "meiryo.ttc", "msgothic.ttc", "msmincho.ttc"];
#[cfg(all(windows, not(test)))]
const SYMBOL_FACES: [&str; 1] = ["seguisym.ttf"];

#[cfg(all(windows, not(test)))]
fn installed_candidates(names: &[&str]) -> Vec<PathBuf> {
    windows_font_directory()
        .into_iter()
        .flat_map(|root| names.iter().map(move |name| root.join(name)))
        .collect()
}

#[cfg(all(windows, not(test)))]
pub(super) fn windows_font_directory() -> Option<PathBuf> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetSystemWindowsDirectoryW(buffer: *mut u16, size: u32) -> u32;
    }

    let mut buffer = [0; 260];
    // The Win32 call writes at most the supplied number of UTF-16 code units.
    let length = unsafe { GetSystemWindowsDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) };
    if length == 0 || length as usize >= buffer.len() {
        return None;
    }
    let root = PathBuf::from(OsString::from_wide(&buffer[..length as usize])).join("Fonts");
    if !fs::symlink_metadata(&root).is_ok_and(|metadata| metadata.is_dir()) {
        return None;
    }
    Some(root)
}

#[cfg(all(target_os = "linux", not(test)))]
fn installed_candidates(preferred: &[&str]) -> Vec<PathBuf> {
    linux_candidates(
        ["/usr/share/fonts", "/usr/local/share/fonts"].map(PathBuf::from),
        preferred,
    )
}

// Prefer Japanese families over aliases that may resolve to non-Japanese CJK faces.
#[cfg(any(test, target_os = "linux"))]
const JAPANESE_FACES: [&str; 12] = [
    "notosansjp",
    "sourcehansansjp",
    "notosanscjkjp",
    "notosanscjk-regular",
    "ipag",
    "takao",
    "vlgothic",
    "notoserifjp",
    "sourcehanserifjp",
    "notoserifcjkjp",
    "notoserifcjk-regular",
    "ipam",
];
#[cfg(any(test, target_os = "linux"))]
const SYMBOL_FACES: [&str; 1] = ["dejavusans"];

#[cfg(any(test, target_os = "linux"))]
fn linux_candidates(roots: impl IntoIterator<Item = PathBuf>, preferred: &[&str]) -> Vec<PathBuf> {
    let mut directories: Vec<_> = roots
        .into_iter()
        .filter(|path| fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_dir()))
        .collect();
    let mut candidates = Vec::new();
    while let Some(directory) = directories.pop() {
        for entry in fs::read_dir(directory).into_iter().flatten().flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                directories.push(entry.path());
            } else if kind.is_file() {
                let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                let Some((stem, extension)) = name.rsplit_once('.') else {
                    continue;
                };
                if matches!(extension, "ttf" | "otf" | "ttc" | "otc")
                    && let Some(rank) = preferred.iter().position(|prefix| stem.starts_with(prefix))
                {
                    let non_regular = stem != preferred[rank]
                        && !stem.ends_with("-regular")
                        && !stem.ends_with("[wght]");
                    candidates.push((rank, non_regular, entry.path()));
                }
            }
        }
    }
    candidates.sort_unstable();
    candidates.into_iter().map(|(_, _, path)| path).collect()
}

/// The first file with a face that draws all of `sample`.
fn select(paths: impl IntoIterator<Item = PathBuf>, sample: &str) -> Option<Arc<FontData>> {
    paths.into_iter().find_map(|path| load(&path, sample))
}

fn load(path: &Path, sample: &str) -> Option<Arc<FontData>> {
    const MAX_BYTES: u64 = 128 * 1024 * 1024;
    if !fs::symlink_metadata(path).ok()?.is_file() {
        return None;
    }
    let file = File::open(path).ok()?;
    let size = file.metadata().ok()?.len();
    if !(12..=MAX_BYTES).contains(&size) {
        return None;
    }
    let mut bytes = Vec::with_capacity(size as usize);
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 != size {
        return None;
    }
    let faces = match bytes.get(..4)? {
        b"ttcf" => {
            let count = u32::from_be_bytes(bytes.get(8..12)?.try_into().ok()?);
            // shortcut: system collections have few faces, revisit the cap for larger collections.
            if count > 32 || count as usize > (bytes.len() - 12) / 4 {
                return None;
            }
            count
        }
        b"OTTO" | b"true" | b"\0\x01\0\0" => 1,
        _ => return None,
    };

    let mut data = Arc::new(FontData::from_owned(bytes));
    for index in 0..faces {
        Arc::get_mut(&mut data)?.index = index;
        let mut definitions = FontDefinitions::empty();
        definitions.font_data.insert(FALLBACK.into(), data.clone());
        definitions
            .families
            .insert(FontFamily::Proportional, vec![FALLBACK.into()]);
        // egui panics on invalid font data, so probe the same parser offscreen first.
        let renders_sample = std::panic::catch_unwind(|| {
            let mut fonts = Fonts::new(1024, AlphaFromCoverage::default(), definitions);
            let font = FontId::proportional(16.0);
            let mut view = fonts.with_pixels_per_point(1.0);
            view.has_glyphs(&font, sample)
                && view
                    .layout_no_wrap(sample.into(), font, Color32::WHITE)
                    .rows
                    .iter()
                    .flat_map(|row| &row.glyphs)
                    .all(|glyph| glyph.uv_rect.min != glyph.uv_rect.max)
        });
        if matches!(renders_sample, Ok(true)) {
            return Some(data);
        }
    }
    None
}

#[cfg(test)]
mod tests;
