// SPDX-License-Identifier: AGPL-3.0-only
// Navigation behavior adapted from Nota, Copyright (c) 2026 Nota DAW Team and contributors.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Component, Path, PathBuf};

use super::{Entry, kit_samples, library::OtherFile};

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
        let listed =
            |path: &Path| kit_samples::is_folder(path) || self.directories.contains_key(path);
        self.back.retain(|p| p.as_deref().is_none_or(listed));
        self.forward.retain(|p| p.as_deref().is_none_or(listed));
        self.expanded.retain(|p| listed(p));
        if self.location.as_ref().is_some_and(|p| !self.can_browse(p)) {
            self.set_location(None);
        }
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
        path.parent()
            .and_then(|folder| self.other_files.get(folder))
            .is_some_and(|files| {
                files
                    .iter()
                    .any(|file| Some(file.name.as_os_str()) == path.file_name())
            })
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

    pub(super) fn breadcrumbs(&self) -> Vec<&Path> {
        let mut segments = Vec::new();
        let mut current = self.location.as_deref();
        while let Some(folder) = current {
            segments.push(folder);
            current = self.display_parent(folder);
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
        if self.location == location || location.as_ref().is_some_and(|p| !self.can_browse(p)) {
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
                    self.go(self.parent(folder));
                }
            }
            _ => {}
        }
    }

    fn set_location(&mut self, location: Location) {
        self.location = location;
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
        if !self.roots.iter().any(|root| path.starts_with(root)) {
            return None;
        }
        // Only paths already indexed under approved roots are available to navigation.
        if let Some((path, _)) = self.directories.get_key_value(&path) {
            return Some((Some(path.clone()), None));
        }
        let index = library
            .binary_search_by(|entry| entry.path.cmp(&path))
            .ok()?;
        let entry = &library[index];
        if !entry.playable() {
            return None;
        }
        let file = &entry.path;
        let folder = file
            .parent()
            .filter(|folder| self.directories.contains_key(*folder))?;
        Some((Some(folder.to_owned()), Some(file.clone())))
    }

    pub(super) fn tree_rows<'a>(
        &'a self,
        library: &'a [Entry],
        matches: &[&'a Entry],
        query: &str,
        single_root: Option<&Path>,
        folder_matches: impl Fn(&Path) -> bool,
    ) -> Vec<Row<'a>> {
        let mut rows = Vec::new();
        let searching = !query.is_empty();
        let mut visible = BTreeSet::new();
        if searching {
            for path in matches.iter().map(|entry| entry.path.as_path()).chain(
                self.directories
                    .keys()
                    .filter(|folder| folder_matches(folder))
                    .map(PathBuf::as_path),
            ) {
                for ancestor in std::iter::successors(Some(path), |p| self.display_parent(p)) {
                    if !visible.insert(ancestor) {
                        break;
                    }
                }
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
        let directories = match self.location.as_ref() {
            Some(folder) => self.directories.get(folder).map_or(&[][..], Vec::as_slice),
            None => &self.roots,
        };
        let mut rows: Vec<_> = directories
            .iter()
            .filter(|path| self.location.is_some() || !self.pack_parents.contains_key(*path))
            .filter(|path| folder_matches(path))
            .map(|path| Row::folder(path, 0))
            .collect();
        let first_file = rows.len();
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
            && let Some(files) = self
                .location
                .as_ref()
                .and_then(|folder| self.other_files.get(folder))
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
