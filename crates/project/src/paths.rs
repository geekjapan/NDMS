// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::VecDeque;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use crate::ProjectError;

#[derive(Debug, Clone)]
pub(crate) struct SearchRoot {
    supplied: PathBuf,
    canonical: PathBuf,
}

impl SearchRoot {
    pub(crate) fn new(path: &Path) -> Result<Self, ProjectError> {
        let supplied =
            std::path::absolute(path).map_err(|source| ProjectError::io(path, source))?;
        let canonical = supplied
            .canonicalize()
            .map_err(|source| ProjectError::io(path, source))?;
        if !canonical.is_dir() {
            return Err(ProjectError::NotDirectory(canonical));
        }
        Ok(Self {
            supplied,
            canonical,
        })
    }

    pub(crate) fn path(&self) -> &Path {
        &self.canonical
    }

    pub(crate) fn resolve_absolute(&self, path: &Path) -> Option<Result<PathBuf, ProjectError>> {
        let relative = path
            .strip_prefix(&self.supplied)
            .or_else(|_| path.strip_prefix(&self.canonical))
            .ok()?;
        Some(self.resolve(relative))
    }

    pub(crate) fn resolve(&self, relative: &Path) -> Result<PathBuf, ProjectError> {
        let requested = self.canonical.join(relative);
        let mut pending = VecDeque::new();
        for component in relative.components() {
            match component {
                Component::Normal(name) => pending.push_back(name.to_owned()),
                Component::CurDir => {}
                _ => return Err(ProjectError::UnsafeReference(requested)),
            }
        }

        let mut current = self.canonical.clone();
        let mut links = 0;
        while let Some(name) = pending.pop_front() {
            if name == ".." {
                if current == self.canonical {
                    return Err(ProjectError::UnsafeReference(requested));
                }
                current.pop();
                continue;
            }
            let candidate = current.join(name);
            let metadata = fs::symlink_metadata(&candidate)
                .map_err(|source| ProjectError::io(&candidate, source))?;
            if metadata.is_symlink() {
                links += 1;
                if links > 40 {
                    return Err(ProjectError::UnsafeReference(requested));
                }
                let target = fs::read_link(&candidate)
                    .map_err(|source| ProjectError::io(&candidate, source))?;
                let target = if target.is_absolute() {
                    current.clone_from(&self.canonical);
                    target
                        .strip_prefix(&self.canonical)
                        .or_else(|_| target.strip_prefix(&self.supplied))
                        .map_err(|_| ProjectError::UnsafeReference(requested.clone()))?
                } else {
                    &target
                };
                let mut components = VecDeque::new();
                for component in target.components() {
                    match component {
                        Component::Normal(name) => components.push_back(name.to_owned()),
                        Component::ParentDir => components.push_back("..".into()),
                        Component::CurDir => {}
                        _ => return Err(ProjectError::UnsafeReference(requested)),
                    }
                }
                components.append(&mut pending);
                pending = components;
            } else if pending.is_empty() {
                if metadata.is_file() {
                    let resolved = candidate
                        .canonicalize()
                        .map_err(|source| ProjectError::io(&candidate, source))?;
                    if !resolved.starts_with(&self.canonical) {
                        return Err(ProjectError::UnsafeReference(requested));
                    }
                    return Ok(resolved);
                }
                return Err(ProjectError::NotFile(candidate));
            } else if metadata.is_dir() {
                current = candidate;
            } else {
                return Err(ProjectError::NotDirectory(candidate));
            }
        }
        Err(ProjectError::NotFile(current))
    }
}

pub(crate) fn reference_path(reference: &str) -> Result<PathBuf, ProjectError> {
    let normalized = reference.replace('\\', "/");
    let path = PathBuf::from(normalized);
    if reference.is_empty()
        || reference.contains('\0')
        || path.components().any(|part| part == Component::ParentDir)
    {
        return Err(ProjectError::UnsafeReference(path));
    }
    #[cfg(not(windows))]
    if reference.as_bytes().get(1) == Some(&b':') || reference.starts_with("\\\\") {
        return Err(ProjectError::UnsafeReference(path));
    }
    Ok(path)
}

pub(crate) fn is_missing(error: &ProjectError) -> bool {
    matches!(error, ProjectError::Io { source, .. } if source.kind() == io::ErrorKind::NotFound)
}
