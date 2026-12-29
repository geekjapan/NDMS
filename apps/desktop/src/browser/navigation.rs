// SPDX-License-Identifier: AGPL-3.0-only
// Navigation behavior adapted from Nota, Copyright (c) 2026 Nota DAW Team and contributors.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Component, Path, PathBuf};

use std::sync::{Arc, OnceLock};

use super::{
    Entry, Scan, ScanResult, kit_samples,
    library::{self, OtherFile},
    user_dirs,
};

const HISTORY_CAP: usize = 100;
type Location = Option<PathBuf>;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Mode {
    #[default]
    Tree,
    Browse,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum KeyAction {
    Back,
    Forward,
    Up,
    EditPath,
    PreviousRow,
    NextRow,
    Left,
    Right,
    Enter,
    Audition,
}

#[derive(Clone, Default)]
pub(super) struct Files {
    pub(super) mode: Mode,
    pub(super) volumes: Option<Vec<PathBuf>>,
    // A one-level read belongs only to this visit. It never joins the library index.
    listing: Option<Arc<OnceLock<ScanResult>>>,
    pub(super) pending_file: Option<PathBuf>,
    pub(super) cursor: Option<PathBuf>,
    pub(super) edit_path: Option<String>,
    pub(super) focus_path: bool,
    pub(super) focus_list: bool,
    pub(super) key: Option<KeyAction>,
    pub(super) scroll_to_cursor: bool,
    pub(super) scroll_to_top: bool,
    pub(super) scroll_offset: f32,
    pub(super) location: Location,
    started: bool,
    pub(super) back: VecDeque<Location>,
    pub(super) forward: VecDeque<Location>,
    pub(super) expanded: BTreeSet<PathBuf>,
    pub(super) roots: Vec<PathBuf>,
    pub(super) project_source: Option<Entry>,
    directories: BTreeMap<PathBuf, Vec<PathBuf>>,
    // Display parents for packs stored outside the user's sample folders.
    pack_parents: BTreeMap<PathBuf, PathBuf>,
    files: BTreeMap<PathBuf, Vec<usize>>,
    // Folders with a listed file somewhere below them.
    leading: BTreeSet<PathBuf>,
    other_files: BTreeMap<PathBuf, Vec<OtherFile>>,
}

pub(super) struct Row<'a> {
    pub(super) path: &'a Path,
    pub(super) file: Option<&'a Entry>,
    pub(super) other: Option<&'a OtherFile>,
    pub(super) depth: usize,
}

impl<'a> Row<'a> {
    pub(super) fn file(file: &'a Entry, depth: usize) -> Self {
        Self {
            path: &file.path,
            file: Some(file),
            other: None,
            depth,
        }
    }

    fn other(file: &'a OtherFile) -> Self {
        Self {
            path: Path::new(&file.name),
            file: None,
            other: Some(file),
            depth: 0,
        }
    }

    pub(super) fn selectable(&self) -> bool {
        self.other.is_none() && self.file.is_none_or(Entry::playable)
    }

    pub(super) fn folder(path: &'a Path, depth: usize) -> Self {
        Self {
            path,
            file: None,
            other: None,
            depth,
        }
    }
}

pub(super) fn file_icon(ui: &mut eframe::egui::Ui, path: Option<&Path>) {
    use eframe::egui::{Sense, Stroke, StrokeKind, vec2};
    let (rect, _) = ui.allocate_exact_size(vec2(12., 12.), Sense::hover());
    let ink = ui.visuals().weak_text_color();
    let painter = ui.painter();
    match path {
        None => {
            painter.rect_stroke(
                rect.shrink2(vec2(2., 0.)),
                1.,
                Stroke::new(1., ink),
                StrokeKind::Inside,
            );
        }
        Some(path) if super::is_midi(path) => {
            for (x, y) in [(0., 8.), (4., 5.), (7., 2.)] {
                painter.hline(
                    rect.left() + x..=rect.left() + x + 4.,
                    rect.top() + y,
                    Stroke::new(2., ink),
                );
            }
        }
        Some(_) => {
            for (i, h) in [2., 4., 6., 3., 1.].into_iter().enumerate() {
                let y = rect.center().y;
                painter.vline(
                    rect.left() + 1. + 2.5 * i as f32,
                    y - h..=y + h,
                    Stroke::new(1.5, ink),
                );
            }
        }
    }
}

pub(super) fn name(path: &Path) -> &str {
    path.file_name()
        .and_then(|name| name.to_str())
        .or_else(|| path.to_str())
        .unwrap_or("Folder")
}

impl Files {
    pub(super) fn rebuild<'a>(
        &mut self,
        mut roots: Vec<PathBuf>,
        scanned: impl Iterator<Item = &'a PathBuf>,
        library: &[Entry],
        downloads: Option<(&Path, &[PathBuf])>,
    ) {
        let mut seen = BTreeSet::new();
        roots.retain(|root| seen.insert(root.clone()));
        let paths: BTreeSet<_> = roots.iter().cloned().chain(scanned.cloned()).collect();
        let mut directories: BTreeMap<_, Vec<_>> = paths
            .iter()
            .map(|path| (path.clone(), Vec::new()))
            .collect();
        for path in paths {
            if let Some(children) = path.parent().and_then(|p| directories.get_mut(p)) {
                children.push(path);
            }
        }
        self.pack_parents.clear();
        if let Some((home, packs)) = downloads
            && home.is_absolute()
            && !packs.is_empty()
            && let Some(children) = directories.get_mut(home)
        {
            let group = children
                .iter()
                .position(|p| name(p).eq_ignore_ascii_case("Downloaded"))
                .map(|i| children.remove(i))
                .unwrap_or_else(|| {
                    let group = PathBuf::from("Downloaded");
                    self.pack_parents.insert(group.clone(), home.to_owned());
                    group
                });
            children.insert(0, group.clone());
            let entries = directories.entry(group.clone()).or_default();
            for pack in packs {
                self.pack_parents.insert(pack.clone(), group.clone());
                entries.push(pack.clone());
            }
        }
        let retained = |path: &Path| {
            directories.contains_key(path)
                || kit_samples::is_folder(path)
                || path.is_absolute() && !self.directories.contains_key(path)
        };
        self.back.retain(|p| p.as_deref().is_none_or(retained));
        self.forward.retain(|p| p.as_deref().is_none_or(retained));
        if self.location.as_deref().is_some_and(|p| !retained(p)) {
            self.set_location(None);
        } else if self
            .location
            .as_ref()
            .is_some_and(|p| directories.contains_key(p))
        {
            self.listing = None;
        }
        self.roots = roots;
        self.directories = directories;
        self.other_files
            .retain(|folder, _| self.directories.contains_key(folder));
        self.files.clear();
        for (index, entry) in library.iter().enumerate() {
            if let Some(parent) = entry.path.parent()
                && self.directories.contains_key(parent)
            {
                self.files.entry(parent.to_owned()).or_default().push(index);
            }
        }
        self.expanded
            .retain(|p| kit_samples::is_folder(p) || self.directories.contains_key(p));
        let mut leading = BTreeSet::new();
        for (folder, files) in &self.files {
            if files.iter().any(|&index| library[index].playable()) {
                self.lead_to(folder, &mut leading);
            }
        }
        self.leading = leading.into_iter().map(Path::to_owned).collect();
    }

    /// Adds the path and everything above it, up to its root.
    fn lead_to<'a>(&'a self, path: &'a Path, folders: &mut BTreeSet<&'a Path>) {
        for folder in std::iter::successors(Some(path), |p| self.display_parent(p)) {
            if !folders.insert(folder) {
                break;
            }
        }
    }

    pub(super) fn refresh_listing(&mut self, ctx: &eframe::egui::Context) {
        let Some(path) = &self.location else {
            self.volumes.get_or_insert_with(user_dirs::volumes);
            return;
        };
        if self.listing.is_some() || self.can_browse(path) || !path.is_absolute() {
            return;
        }
        let result = Arc::new(OnceLock::new());
        self.listing = Some(result.clone());
        let path = path.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let read = library::list_folder(&path).map_err(|e| e.to_string());
            let _ = result.set(read);
            ctx.request_repaint();
        });
    }

    pub(super) fn loading(&self) -> bool {
        self.listing.as_ref().is_some_and(|job| job.get().is_none())
    }

    pub(super) fn listing_failed(&self) -> bool {
        self.listing
            .as_ref()
            .is_some_and(|job| matches!(job.get(), Some(Err(_))))
    }

    fn listed(&self) -> Option<&Scan> {
        self.listing.as_ref()?.get()?.as_ref().ok()
    }

    pub(super) fn listed_file(&self, path: &Path) -> bool {
        self.mode == Mode::Browse
            && self
                .listed()
                .is_some_and(|listing| listing.files.iter().any(|entry| entry.path == path))
    }

    pub(super) fn listed_folder(&self, path: &Path) -> bool {
        self.mode == Mode::Browse
            && (self.location.as_deref() == Some(path) && self.listed().is_some()
                || self
                    .listed()
                    .is_some_and(|listing| listing.directories.iter().any(|p| p == path)))
    }

    pub(super) fn replace_other_files(
        &mut self,
        root: &Path,
        mut files: BTreeMap<PathBuf, Vec<OtherFile>>,
    ) {
        self.other_files
            .retain(|folder, _| !folder.starts_with(root));
        self.other_files.append(&mut files);
    }

    pub(super) fn indexed_other_file(&self, path: &Path) -> bool {
        contains_other(&self.other_files, path)
    }

    pub(super) fn listed_other_file(&self, path: &Path) -> bool {
        self.mode == Mode::Browse
            && self
                .listed()
                .is_some_and(|scan| contains_other(&scan.other_files, path))
    }

    pub(super) fn has_children(&self, path: &Path) -> bool {
        kit_samples::is_folder(path)
            || self
                .directories
                .get(path)
                .is_some_and(|dirs| !dirs.is_empty())
            || self.files.get(path).is_some_and(|files| !files.is_empty())
    }

    pub(super) fn change_mode(&mut self, mode: Mode, default: Location) {
        if self.mode == mode {
            return;
        }
        self.mode = mode;
        if mode == Mode::Tree && self.listing.take().is_some() {
            self.cursor = None;
            self.pending_file = None;
        }
        self.edit_path = None;
        self.scroll_to_top = true;
        if self.mode == Mode::Browse {
            let folder = self.cursor.as_ref().filter(|p| self.can_browse(p)).cloned();
            if !self.started {
                self.started = true;
                self.set_location(folder.or(default));
            } else if let Some(folder) = folder {
                self.go(Some(folder));
            }
        }
    }

    fn display_parent<'a>(&'a self, path: &'a Path) -> Option<&'a Path> {
        if let Some(parent) = self.pack_parents.get(path) {
            return Some(parent);
        }
        if self.roots.iter().any(|root| root == path) {
            return None;
        }
        path.parent().filter(|parent| self.can_browse(parent))
    }

    pub(super) fn parent(&self, folder: &Path) -> Location {
        self.display_parent(folder).map(Path::to_owned)
    }

    pub(super) fn expand_parents(&mut self, path: &Path) {
        let mut folder = self.parent(path);
        while let Some(current) = folder {
            folder = self.parent(&current);
            self.expanded.insert(current);
        }
    }

    fn browse_parent<'a>(&'a self, path: &'a Path) -> Option<&'a Path> {
        if let Some(parent) = self.pack_parents.get(path) {
            return Some(parent);
        }
        #[cfg(target_os = "macos")]
        if path.parent() == Some(Path::new("/Volumes")) {
            return None;
        }
        path.parent().filter(|p| !p.as_os_str().is_empty())
    }

    pub(super) fn breadcrumbs(&self) -> Vec<&Path> {
        let mut segments = Vec::new();
        let mut current = self.location.as_deref();
        while let Some(folder) = current {
            segments.push(folder);
            current = self.browse_parent(folder);
        }
        segments.reverse();
        segments
    }

    pub(super) fn indexed_folder(&self, path: &Path) -> bool {
        self.directories.contains_key(path)
    }

    fn can_browse(&self, path: &Path) -> bool {
        kit_samples::is_folder(path)
            || self.directories.contains_key(path)
            || self
                .project_source
                .as_ref()
                .and_then(|entry| entry.path.parent())
                == Some(path)
    }

    pub(super) fn clear_project_source(&mut self) {
        let Some(entry) = self.project_source.take() else {
            return;
        };
        let folder = entry.path.parent();
        if folder.is_some_and(|path| !self.directories.contains_key(path)) {
            self.back.retain(|path| path.as_deref() != folder);
            self.forward.retain(|path| path.as_deref() != folder);
            if self.location.as_deref() == folder {
                self.set_location(None);
            }
        }
    }

    pub(super) fn go(&mut self, location: Location) {
        if self.location == location
            || location
                .as_ref()
                .is_some_and(|p| !p.is_absolute() && !self.can_browse(p))
        {
            return;
        }
        self.forward.clear();
        push(&mut self.back, self.location.clone());
        self.set_location(location);
    }

    pub(super) fn navigate(&mut self, action: KeyAction) {
        match action {
            KeyAction::Back => {
                if let Some(location) = self.back.pop_back() {
                    push(&mut self.forward, self.location.clone());
                    self.set_location(location);
                }
            }
            KeyAction::Forward => {
                if let Some(location) = self.forward.pop_back() {
                    push(&mut self.back, self.location.clone());
                    self.set_location(location);
                }
            }
            KeyAction::Up => {
                if let Some(folder) = &self.location {
                    self.go(self.browse_parent(folder).map(Path::to_owned));
                }
            }
            _ => {}
        }
    }

    fn set_location(&mut self, location: Location) {
        self.location = location;
        self.listing = None;
        self.pending_file = None;
        self.cursor = None;
        self.edit_path = None;
        self.scroll_to_top = true;
    }

    pub(super) fn edit_target(
        &self,
        library: &[Entry],
        input: &str,
        home_dir: impl FnOnce() -> Option<PathBuf>,
    ) -> Option<(Location, Option<PathBuf>)> {
        let input = input.trim();
        let input = match input.as_bytes() {
            [quote @ (b'"' | b'\''), .., end] if quote == end => &input[1..input.len() - 1],
            _ => input,
        };
        if input.is_empty() {
            return Some((None, None));
        }
        let home_relative = input
            .strip_prefix("~/")
            .or_else(|| input.strip_prefix("~\\"))
            .or_else(|| (input == "~").then_some(""));
        let mut path = PathBuf::from(home_relative.unwrap_or(input));
        if let Some((scheme, suffix)) = input.split_once(':')
            && suffix.starts_with("//")
            && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"+.-".contains(&c))
        {
            if !scheme.eq_ignore_ascii_case("file") {
                return None;
            }
            path = local_file_uri(suffix)?;
        }
        if input.bytes().any(|b| b.is_ascii_control())
            || path.components().any(|part| part == Component::ParentDir)
        {
            return None;
        }
        if home_relative.is_some() {
            if path.has_root() || matches!(path.components().next(), Some(Component::Prefix(_))) {
                return None;
            }
            let home = home_dir().filter(|home| home.is_absolute())?;
            path = home.join(path);
        } else if !path.is_absolute() {
            path = self.location.as_ref()?.join(path);
        }
        #[cfg(windows)]
        if !self.roots.iter().any(|root| path.starts_with(root))
            && let Some(Component::Prefix(prefix)) = path.components().next()
            && matches!(prefix.kind(), std::path::Prefix::Disk(_))
        {
            // Approved local drives may be stored with the verbatim Windows prefix.
            path = PathBuf::from(format!(r"\\?\{}", path.to_str()?.replace('/', "\\")));
        }
        if self.roots.iter().any(|root| path.starts_with(root)) {
            if let Some((path, _)) = self.directories.get_key_value(&path) {
                return Some((Some(path.clone()), None));
            }
            if let Ok(index) = library.binary_search_by(|entry| entry.path.cmp(&path)) {
                let entry = &library[index];
                let parent = entry.path.parent()?;
                if entry.playable() && self.indexed_folder(parent) {
                    return Some((Some(parent.to_owned()), Some(entry.path.clone())));
                }
            }
        }
        if !path.is_absolute() || path.canonicalize().ok()? != path {
            return None;
        }
        if path.is_dir() {
            return Some((Some(path), None));
        }
        let parent = path.parent()?;
        if self.indexed_folder(parent)
            || !path.is_file()
            || !(library::supported(&path) || super::is_midi(&path))
            || name(&path).starts_with('.')
        {
            return None;
        }
        Some((Some(parent.to_owned()), Some(path)))
    }

    /// The folders and files of the tree. A folder below a root is left out unless it leads
    /// to a file, as in GetOrCreateFolder of BrowserViewModel.cs. With `matches`, every folder
    /// that leads to one is open (LibraryRows.cs 41-71).
    pub(super) fn tree_rows<'a>(
        &'a self,
        library: &'a [Entry],
        matches: Option<&[&'a Entry]>,
        single_root: Option<&Path>,
        folder_matches: impl Fn(&Path) -> bool,
    ) -> Vec<Row<'a>> {
        let mut rows = Vec::new();
        let searching = matches.is_some();
        let mut visible = BTreeSet::new();
        if let Some(matches) = matches {
            for path in matches.iter().map(|entry| entry.path.as_path()).chain(
                self.directories
                    .keys()
                    .filter(|folder| self.leading.contains(*folder) || self.roots.contains(folder))
                    .filter(|folder| folder_matches(folder))
                    .map(PathBuf::as_path),
            ) {
                self.lead_to(path, &mut visible);
            }
        }
        let mut stack: Vec<_> = self
            .roots
            .iter()
            .rev()
            .filter(|p| !self.pack_parents.contains_key(*p))
            .map(|p| Row::folder(p, 0))
            .collect();
        while let Some(row) = stack.pop() {
            if searching && !visible.contains(row.path) {
                continue;
            }
            let hide = Some(row.path) == single_root;
            if row.file.is_none() && (hide || searching || self.expanded.contains(row.path)) {
                let child_depth = if hide { 0 } else { row.depth + 1 };
                if let Some(files) = self.files.get(row.path) {
                    stack.extend(
                        files
                            .iter()
                            .rev()
                            .map(|&index| &library[index])
                            .filter(|entry| entry.playable())
                            .map(|entry| Row::file(entry, child_depth)),
                    );
                }
                if let Some(children) = self.directories.get(row.path) {
                    stack.extend(
                        children
                            .iter()
                            .rev()
                            .filter(|p| self.leading.contains(*p))
                            .filter(|p| self.display_parent(p) == Some(row.path))
                            .map(|p| Row::folder(p, child_depth)),
                    );
                }
            }
            if !hide {
                rows.push(row);
            }
        }
        rows
    }

    pub(super) fn browse_rows<'a>(
        &'a self,
        library: &'a [Entry],
        folder_matches: impl Fn(&Path) -> bool,
        sample_matches: impl Fn(&Entry) -> bool,
        other_terms: Option<&[&str]>,
    ) -> Vec<Row<'a>> {
        let listing = self.listed();
        let directories = match self.location.as_ref() {
            Some(folder) => listing
                .map(|scan| &scan.directories)
                .or_else(|| self.directories.get(folder))
                .map_or(&[][..], Vec::as_slice),
            None => &self.roots,
        };
        let mut rows: Vec<_> = directories
            .iter()
            .filter(|path| self.location.is_some() || !self.pack_parents.contains_key(*path))
            .filter(|path| folder_matches(path))
            .map(|path| Row::folder(path, 0))
            .collect();
        if self.location.is_none()
            && let Some(volumes) = &self.volumes
        {
            rows.extend(
                volumes
                    .iter()
                    .filter(|path| !self.roots.contains(path) && folder_matches(path))
                    .map(|path| Row::folder(path, 0)),
            );
        }
        let first_file = rows.len();
        if let Some(scan) = listing {
            rows.extend(
                scan.files
                    .iter()
                    .filter(|entry| sample_matches(entry))
                    .map(|entry| Row::file(entry, 0)),
            );
        }
        if let Some(files) = self
            .location
            .as_ref()
            .and_then(|folder| self.files.get(folder))
        {
            rows.extend(
                files
                    .iter()
                    .map(|&i| &library[i])
                    .filter(|entry| sample_matches(entry))
                    .map(|entry| Row::file(entry, 0)),
            );
        }
        if let Some(entry) = &self.project_source
            && entry.path.parent() == self.location.as_deref()
            && sample_matches(entry)
        {
            rows.push(Row::file(entry, 0));
        }
        if let Some(terms) = other_terms
            && let Some(files) = self.location.as_ref().and_then(|folder| {
                self.other_files
                    .get(folder)
                    .or_else(|| listing?.other_files.get(folder))
            })
        {
            rows.extend(
                files
                    .iter()
                    .filter(|file| file.matches(terms))
                    .map(Row::other),
            );
            rows[first_file..].sort_unstable_by(|a, b| name(a.path).cmp(name(b.path)));
        }
        rows
    }
}

fn contains_other(entries: &BTreeMap<PathBuf, Vec<OtherFile>>, path: &Path) -> bool {
    path.parent()
        .and_then(|folder| entries.get(folder))
        .is_some_and(|files| {
            files
                .iter()
                .any(|file| Some(file.name.as_os_str()) == path.file_name())
        })
}

fn local_file_uri(suffix: &str) -> Option<PathBuf> {
    let (authority, path) = suffix.strip_prefix("//")?.split_once('/')?;
    if (!authority.is_empty() && !authority.eq_ignore_ascii_case("localhost"))
        || path.starts_with('/')
        || path.contains(['?', '#', '\\'])
    {
        return None;
    }
    let mut bytes = path.bytes();
    let mut decoded = vec![b'/'];
    while let Some(byte) = bytes.next() {
        let byte = if byte == b'%' {
            let high = char::from(bytes.next()?).to_digit(16)? as u8;
            let low = char::from(bytes.next()?).to_digit(16)? as u8;
            let decoded = (high << 4) | low;
            if matches!(decoded, b'/' | b'\\') {
                return None;
            }
            decoded
        } else {
            byte
        };
        if byte.is_ascii_control() {
            return None;
        }
        decoded.push(byte);
    }
    let path = std::str::from_utf8(&decoded).ok()?;
    if path.split('/').any(|part| matches!(part, "." | "..")) {
        return None;
    }
    #[cfg(windows)]
    let path = &path[1..];
    let path = PathBuf::from(path);
    path.is_absolute().then_some(path)
}

fn push(history: &mut VecDeque<Location>, location: Location) {
    if history.len() == HISTORY_CAP {
        history.pop_front();
    }
    history.push_back(location);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn f1781_path_edit_resolves_only_exact_indexed_paths_under_approved_roots() {
        #[cfg(not(windows))]
        let (root, uri_path) = (PathBuf::from("/approved"), "/approved");
        #[cfg(windows)]
        let (root, uri_path) = (PathBuf::from(r"\\?\C:\approved"), "/C:/approved");
        let folder = root.join("素材 Pack");
        let target = folder.join("音 #1.mid");
        let outside = root.with_file_name("not approved");
        let outside_file = outside.join("external.mid");
        let mut library = vec![
            Entry::new(target.clone(), String::new()),
            Entry::new(outside_file.clone(), String::new()),
        ];
        library.sort_by(|a, b| a.path.cmp(&b.path));
        let mut files = Files::default();
        files.rebuild(
            vec![root.clone()],
            [&folder, &outside].into_iter(),
            &library,
            None,
        );
        files.go(Some(folder.clone()));
        let expected = Some((Some(folder.clone()), Some(target.clone())));
        let encoded_path = format!("{uri_path}/%E7%B4%A0%E6%9D%90%20Pack/%E9%9F%B3%20%231.mid");
        for input in [
            format!("  '{}'  ", target.display()),
            format!("\"{}\"", target.display()),
            "音 #1.mid".into(),
            format!("file://{encoded_path}"),
            format!("'FILE://localhost{encoded_path}'"),
        ] {
            assert_eq!(
                files.edit_target(&library, &input, || None),
                expected,
                "{input}"
            );
        }
        assert_eq!(
            files.edit_target(&library, &format!("file://{uri_path}/素材%20Pack"), || None),
            Some((Some(folder), None))
        );
        for input in [
            format!("https://localhost{encoded_path}"),
            format!("file://server{encoded_path}"),
            format!("file://localhost@server{encoded_path}"),
            format!("file://localhost:80{encoded_path}"),
            format!("file:///{encoded_path}"),
            format!("file://{encoded_path}?q=1"),
            format!("file://{encoded_path}#tag"),
            format!("file://{uri_path}/%FF"),
            format!("file://{uri_path}/%00"),
            format!("file://{uri_path}/%A"),
            format!("file://{uri_path}/%XZ"),
            format!("file://{uri_path}/%2e%2E{encoded_path}"),
            format!("file://{uri_path}/%2e/素材%20Pack/音%20%231.mid"),
            format!("file:{encoded_path}"),
            format!("file://{uri_path}/素材%20Pack%2f音%20%231.mid"),
            "../素材 Pack/音 #1.mid".into(),
            "'unterminated".into(),
            "missing.mid".into(),
            outside.display().to_string(),
            outside_file.display().to_string(),
        ] {
            assert_eq!(
                files.edit_target(&library, &input, || None),
                None,
                "{input}"
            );
        }
    }

    #[test]
    fn f1781_path_edit_limits_home_expansion_to_the_approved_index() {
        #[cfg(not(windows))]
        let home = PathBuf::from("/synthetic-home");
        #[cfg(windows)]
        let home = PathBuf::from(r"C:\synthetic-home");
        let root = home.join("Samples");
        let target = root.join("素材 Beat.wav");
        let library = [Entry::new(target.clone(), String::new())];
        let mut files = Files::default();
        files.rebuild(vec![root.clone()], std::iter::empty(), &library, None);
        for input in [
            "~/Samples/素材 Beat.wav",
            "'~/Samples/素材 Beat.wav'",
            "~\\Samples/素材 Beat.wav",
        ] {
            assert_eq!(
                files.edit_target(&library, input, || Some(home.clone())),
                Some((Some(root.clone()), Some(target.clone())))
            );
        }
        for input in [
            "~",
            "~/Samples/other.wav",
            "~//Samples/素材 Beat.wav",
            "~/Samples/../Samples/素材 Beat.wav",
        ] {
            assert_eq!(
                files.edit_target(&library, input, || Some(home.clone())),
                None,
                "{input}"
            );
        }
        assert_eq!(files.edit_target(&library, "~/Samples", || None), None);
        files.rebuild(vec![home.clone()], [&root].into_iter(), &library, None);
        assert_eq!(
            files.edit_target(&library, "~", || Some(home.clone())),
            Some((Some(home), None))
        );
    }

    #[test]
    #[cfg(unix)]
    fn f1781_path_edit_preserves_literal_relative_apostrophes_and_colons() {
        let root = PathBuf::from("/approved");
        let paths = [root.join("'take.wav"), root.join("take:1.wav")];
        let library = paths
            .each_ref()
            .map(|path| Entry::new(path.to_owned(), String::new()));
        let mut files = Files::default();
        files.rebuild(vec![root.clone()], std::iter::empty(), &library, None);
        files.go(Some(root.clone()));
        for path in paths {
            assert_eq!(
                files.edit_target(&library, name(&path), || panic!("plain lookup only")),
                Some((Some(root.clone()), Some(path)))
            );
        }
    }
}
