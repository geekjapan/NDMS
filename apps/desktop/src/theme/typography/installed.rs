// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::Arc,
};

use eframe::egui::{
    FontData, FontDefinitions, FontFamily,
    epaint::{AlphaFromCoverage, text::Fonts},
};

const MAX_FONT_BYTES: u64 = 128 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Face {
    non_regular: bool,
    path: PathBuf,
    index: u32,
}

type Catalog = BTreeMap<String, Vec<Face>>;

#[cfg(any(not(test), target_os = "linux"))]
pub(super) fn lookup(name: &str) -> Option<Arc<FontData>> {
    static FACES: std::sync::OnceLock<Catalog> = std::sync::OnceLock::new();
    FACES
        .get_or_init(|| catalog(system_roots()))
        .get(&name.to_lowercase())?
        .iter()
        .find_map(load)
}

#[cfg(any(not(test), target_os = "linux"))]
fn system_roots() -> Vec<PathBuf> {
    #[cfg(target_os = "macos")]
    return vec![
        PathBuf::from("/System/Library/Fonts"),
        PathBuf::from("/Library/Fonts"),
    ];
    #[cfg(target_os = "linux")]
    return vec![PathBuf::from("/usr/share/fonts")];
    #[cfg(windows)]
    return super::super::japanese_fonts::windows_font_directory()
        .into_iter()
        .collect();
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    Vec::new()
}

fn catalog(roots: Vec<PathBuf>) -> Catalog {
    let mut catalog = Catalog::new();
    let mut directories = roots;
    let mut remaining = 8192usize;
    // shortcut: system font directories fit within this bound, revisit for large system installations.
    while let Some(dir) = directories.pop() {
        if !fs::symlink_metadata(&dir).is_ok_and(|meta| meta.is_dir()) {
            continue;
        }
        for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
            if remaining == 0 {
                break;
            }
            remaining -= 1;
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if kind.is_dir() {
                directories.push(path);
            } else if kind.is_file()
                && path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| {
                        ["ttf", "otf", "ttc", "otc"]
                            .iter()
                            .any(|suffix| ext.eq_ignore_ascii_case(suffix))
                    })
                && let Some(mut file) = open(&path)
            {
                index_font(&mut file, &path, &mut catalog);
            }
        }
    }
    for faces in catalog.values_mut() {
        faces.sort_unstable();
        faces.dedup();
    }
    catalog
}

fn open(path: &Path) -> Option<File> {
    #[cfg(unix)]
    let file: File = rustix::fs::open(
        path,
        rustix::fs::OFlags::RDONLY
            | rustix::fs::OFlags::NOFOLLOW
            | rustix::fs::OFlags::NONBLOCK
            | rustix::fs::OFlags::CLOEXEC,
        rustix::fs::Mode::empty(),
    )
    .ok()?
    .into();
    #[cfg(windows)]
    let (file, _) = ndms_project::windows_files::open_source(path).ok()?;
    let meta = file.metadata().ok()?;
    (meta.is_file() && (12..=MAX_FONT_BYTES).contains(&meta.len())).then_some(file)
}

fn index_font(file: &mut File, path: &Path, catalog: &mut Catalog) {
    let Some(header) = read_at::<12>(file, 0) else {
        return;
    };
    let offsets = if &header[..4] == b"ttcf" {
        let count = read_u32(&header[8..12]);
        // shortcut: bound the faces read per collection, revisit if larger collections are required.
        if count > 64 {
            return;
        }
        (0..count)
            .map(|index| read_at::<4>(file, 12 + u64::from(index) * 4).map(|data| read_u32(&data)))
            .collect::<Vec<_>>()
    } else {
        vec![Some(0)]
    };
    for (index, offset) in offsets.into_iter().enumerate() {
        let Some(table) = offset.and_then(|offset| name_table(file, u64::from(offset))) else {
            continue;
        };
        let regular = table.iter().any(|(id, name)| {
            matches!(id, 2 | 17)
                && ["regular", "book", "normal", "roman"]
                    .iter()
                    .any(|label| name.eq_ignore_ascii_case(label))
        });
        for (id, name) in table {
            if matches!(id, 1 | 16) {
                catalog.entry(name.to_lowercase()).or_default().push(Face {
                    non_regular: !regular,
                    path: path.to_owned(),
                    index: index as u32,
                });
            }
        }
    }
}

fn name_table(file: &mut File, offset: u64) -> Option<Vec<(u16, String)>> {
    let header = read_at::<12>(file, offset)?;
    if !matches!(&header[..4], b"OTTO" | b"true" | b"\0\x01\0\0") {
        return None;
    }
    let tables = read_u16(&header[4..6]);
    if tables > 256 {
        return None;
    }
    let record = (0..tables).find_map(|table| {
        let record = read_at::<16>(file, offset + 12 + u64::from(table) * 16)?;
        (&record[..4] == b"name").then_some(record)
    })?;
    let start = u64::from(read_u32(&record[8..12]));
    let length = read_u32(&record[12..16]) as usize;
    if !(6..=u16::MAX as usize).contains(&length) {
        return None;
    }
    let mut table = vec![0; length];
    file.seek(SeekFrom::Start(start)).ok()?;
    file.read_exact(&mut table).ok()?;
    let count = usize::from(read_u16(&table[2..4]));
    let strings = usize::from(read_u16(&table[4..6]));
    let records = table.get(6..6 + count * 12)?;
    Some(
        records
            .chunks_exact(12)
            .filter_map(|record| {
                let platform = read_u16(&record[..2]);
                let id = read_u16(&record[6..8]);
                let length = usize::from(read_u16(&record[8..10]));
                if !matches!(id, 1 | 2 | 16 | 17)
                    || !(2..=200).contains(&length)
                    || length % 2 != 0
                    || !matches!(platform, 0 | 3)
                {
                    return None;
                }
                let start = strings + usize::from(read_u16(&record[10..12]));
                let bytes = table.get(start..start + length)?;
                let units: Vec<_> = bytes.chunks_exact(2).map(read_u16).collect();
                let name = String::from_utf16(&units).ok()?;
                (!name.is_empty() && !name.chars().any(char::is_control)).then_some((id, name))
            })
            .collect(),
    )
}

fn read_at<const N: usize>(file: &mut File, offset: u64) -> Option<[u8; N]> {
    let mut data = [0; N];
    file.seek(SeekFrom::Start(offset)).ok()?;
    file.read_exact(&mut data).ok()?;
    Some(data)
}

fn read_u16(data: &[u8]) -> u16 {
    u16::from_be_bytes([data[0], data[1]])
}

fn read_u32(data: &[u8]) -> u32 {
    u32::from_be_bytes([data[0], data[1], data[2], data[3]])
}

fn load(face: &Face) -> Option<Arc<FontData>> {
    let mut bytes = Vec::new();
    open(&face.path)?
        .take(MAX_FONT_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_FONT_BYTES {
        return None;
    }
    let mut data = FontData::from_owned(bytes);
    data.index = face.index;
    let data = Arc::new(data);
    let mut probe = FontDefinitions::empty();
    probe.font_data.insert("probe".into(), data.clone());
    probe
        .families
        .insert(FontFamily::Proportional, vec!["probe".into()]);
    // egui panics when handed an invalid face. Give epaint the same index before publishing it.
    std::panic::catch_unwind(|| Fonts::new(1024, AlphaFromCoverage::default(), probe)).ok()?;
    Some(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indexes_font_family_names_and_loads_only_matching_faces() {
        let root = tempfile::tempdir().unwrap();
        let bundled = FontDefinitions::default();
        fs::write(
            root.path().join("unrelated-filename.ttf"),
            bundled.font_data["Hack"].as_ref(),
        )
        .unwrap();
        fs::write(root.path().join("geIst.ttf"), b"invalid data").unwrap();
        let fonts = catalog(vec![root.path().into()]);
        let face = fonts["hack"].iter().find_map(load).unwrap();
        assert_eq!(face.font, bundled.font_data["Hack"].font);
        assert!(!fonts.contains_key("geist"));
        assert!(!fonts.contains_key("unrelated-filename"));
    }
}
