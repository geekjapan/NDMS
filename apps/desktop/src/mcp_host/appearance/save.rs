// SPDX-License-Identifier: AGPL-3.0-only

use ndms_project::LockedFile;
use ndms_scripts::{LibraryDirectory, LibraryDirectoryIdentity, LibraryFileIdentity};

use super::*;

#[derive(Clone)]
pub(super) struct SavedTheme {
    pub(super) path: PathBuf,
    contents: String,
    identity: (LibraryDirectoryIdentity, LibraryFileIdentity),
}

impl Reviews {
    pub(super) fn update_target(
        &self,
        settings: &Settings,
        draft: &ThemeDraft,
    ) -> Option<SavedTheme> {
        let name = filename(draft)?;
        if let Some(saved) = &self.saved
            && saved.path.file_name()? == name.as_str()
        {
            return Some(saved.clone());
        }
        if !self.share || settings.is_open() || settings.has_script_preview() {
            return None;
        }
        let shared = settings.mcp_user_theme_view();
        let theme = shared
            .themes
            .iter()
            .find(|theme| theme.id() == draft.id())?;
        let directory = LibraryDirectory::open(settings.themes_root()?, false).ok()?;
        Some(SavedTheme {
            path: directory.path().join(&name),
            contents: theme.document_text().to_owned(),
            identity: (
                directory.identity(),
                directory.file_identity(name.as_ref()).ok()?,
            ),
        })
    }
}

impl SavedTheme {
    pub(super) fn write(
        path: &Path,
        draft: &ThemeDraft,
        previous: Option<&Self>,
        installed: bool,
    ) -> Option<Self> {
        let name = filename(draft)?;
        if path.file_name()? != name.as_str() {
            return None;
        }
        let canonical = theme_template(draft.data().clone()).ok()?;
        let text = canonical.document_text();
        if text.len() > 256 * 1024 {
            return None;
        }
        let directory =
            LibraryDirectory::open(path.parent()?, installed && previous.is_none()).ok()?;
        if installed && previous.is_none() {
            let catalog = theme::user::UserThemes::scan(directory.path());
            if catalog.choices.iter().any(|entry| entry.id() == draft.id())
                || directory
                    .names()
                    .ok()?
                    .filter(|entry| !matches!(entry.as_deref(), Ok(n) if n == "." || n == ".."))
                    .take(128)
                    .count()
                    == 128
            {
                return None;
            }
        }
        let staged = directory.stage(text).ok()?;
        let identity = (directory.identity(), staged.file_identity().ok()?);
        if let Some(previous) = previous {
            let (file, current) = directory.open_file_with_identity(name.as_ref()).ok()?;
            let file = LockedFile::try_exclusive(file).ok()?;
            let metadata = file.metadata().ok()?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if metadata.nlink() != 1 {
                    return None;
                }
            }
            if metadata.permissions().readonly()
                || previous.path != path
                || previous.identity != (directory.identity(), current)
                || directory.read(name.as_ref(), 256 * 1024).ok()? != previous.contents
            {
                return None;
            }
            staged.replace_checked(&name, current).ok()?;
        } else {
            staged.publish_new(&name).ok()?;
        }
        Some(Self {
            path: path.to_owned(),
            contents: text.to_owned(),
            identity,
        })
    }
}
