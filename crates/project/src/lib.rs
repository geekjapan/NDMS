// SPDX-License-Identifier: AGPL-3.0-only

mod json;
mod paths;
mod projection;
mod tempo;

use std::io;
use std::path::{Path, PathBuf};

use paths::{SearchRoot, is_missing, reference_path};
use serde_json::{Map, Value, json};
use thiserror::Error;

const CURRENT_VERSION: u32 = 39;

#[derive(Debug, Error)]
pub enum ProjectError {
    #[error("could not access {path}: {source}")]
    Io { path: PathBuf, source: io::Error },
    #[error("could not parse {path}: {source}")]
    Json {
        path: PathBuf,
        source: serde_json::Error,
    },
    #[error("invalid project manifest: {0}")]
    InvalidManifest(String),
    #[error("unsupported project format v{0} (supported versions are v1 through v39)")]
    UnsupportedVersion(u64),
    #[error("reference leaves its permitted directory or is invalid: {0}")]
    UnsafeReference(PathBuf),
    #[error("expected a directory: {0}")]
    NotDirectory(PathBuf),
    #[error("expected a regular file: {0}")]
    NotFile(PathBuf),
    #[error("sample could not be found in the permitted directories: {0}")]
    MissingSample(PathBuf),
}

impl ProjectError {
    fn io(path: &Path, source: io::Error) -> Self {
        Self::Io {
            path: path.to_path_buf(),
            source,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ProjectDocument {
    bundle: Option<SearchRoot>,
    sample_roots: Vec<SearchRoot>,
    manifest: Value,
    original_version: u32,
    import_warnings: Vec<String>,
    warnings: Vec<String>,
}

impl ProjectDocument {
    pub fn open(path: &Path) -> Result<Self, ProjectError> {
        Self::open_with_roots(path, &[])
    }

    /// Opens a bundle with an ordered list of explicitly approved sample directories.
    pub fn open_with_roots(path: &Path, roots: &[PathBuf]) -> Result<Self, ProjectError> {
        let bundle = SearchRoot::new(path)?;
        let mut manifest = json::read(&bundle.resolve(Path::new("project.json"))?)?;
        let root = manifest_object(&mut manifest)?;
        let original_version = version(root)?;
        let mut import_warnings = Vec::new();
        if original_version <= 20 && root.get("mixer").is_none_or(Value::is_null) {
            root.insert(
                "mixer".into(),
                json!({ "panLaw": "balance", "panLawLegacy": true }),
            );
        }
        if original_version <= 33 {
            tempo::migrate(root, &mut import_warnings)?;
        }
        if root.get("sections").is_none_or(Value::is_null) {
            match legacy_sections(&bundle) {
                Ok(Some(sections)) => {
                    root.insert("sections".into(), sections);
                }
                Ok(None) => {}
                Err(error) => {
                    import_warnings.push(format!("Could not import sections.json: {error}"))
                }
            }
        }
        root.insert("formatVersion".into(), json!(CURRENT_VERSION));
        let sample_roots = search_roots(roots)?;
        let mut document = Self {
            bundle: Some(bundle),
            sample_roots,
            manifest,
            original_version,
            import_warnings,
            warnings: Vec::new(),
        };
        document.validate()?;
        Ok(document)
    }

    /// Returns the canonical bundle directory, or an empty path for an unsaved project.
    pub fn root(&self) -> &Path {
        self.bundle.as_ref().map_or(Path::new(""), SearchRoot::path)
    }

    pub fn asset_roots(&self) -> impl Iterator<Item = &Path> {
        self.sample_roots.iter().map(SearchRoot::path)
    }

    /// Replaces all approved external sample directories and refreshes asset warnings.
    pub fn with_asset_roots(&self, roots: &[PathBuf]) -> Result<Self, ProjectError> {
        let sample_roots = search_roots(roots)?;
        let mut document = self.clone();
        document.sample_roots = sample_roots;
        document.validate()?;
        Ok(document)
    }

    pub fn manifest(&self) -> &Value {
        &self.manifest
    }

    pub fn original_version(&self) -> u32 {
        self.original_version
    }

    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    /// Resolves a relative reference against the bundle and then the approved sample roots.
    /// Absolute references must be beneath an approved sample root.
    pub fn resolve_sample(&self, reference: &str) -> Result<PathBuf, ProjectError> {
        let path = reference_path(reference)?;
        if path.is_absolute() {
            let mut permitted = false;
            for result in self
                .sample_roots
                .iter()
                .filter_map(|root| root.resolve_absolute(&path))
            {
                permitted = true;
                match result {
                    Err(error) if is_missing(&error) => {}
                    result => return result,
                }
            }
            if !permitted {
                return Err(ProjectError::UnsafeReference(path));
            }
        } else {
            for root in self.bundle.iter().chain(&self.sample_roots) {
                match root.resolve(&path) {
                    Err(error) if is_missing(&error) => {}
                    result => return result,
                }
            }
        }
        Err(ProjectError::MissingSample(path))
    }

    /// Validates a v39 replacement in the same bundle and sample directories.
    pub fn with_manifest(&self, mut manifest: Value) -> Result<Self, ProjectError> {
        if version(manifest_object(&mut manifest)?)? != CURRENT_VERSION {
            return Err(ProjectError::InvalidManifest(
                "edits must use project format v39".into(),
            ));
        }
        let mut document = Self {
            bundle: self.bundle.clone(),
            sample_roots: self.sample_roots.clone(),
            manifest,
            original_version: self.original_version,
            import_warnings: self.import_warnings.clone(),
            warnings: Vec::new(),
        };
        document.validate()?;
        Ok(document)
    }

    pub fn new() -> Self {
        Self {
            bundle: None,
            sample_roots: Vec::new(),
            manifest: json!({
                "formatVersion": CURRENT_VERSION,
                "app": "Nota",
                "transport": transport_defaults(),
                "tracks": [],
                "master": { "devices": [] },
                "masterVolumeAutomation": [],
                "mixer": { "panLaw": "balance", "panLawLegacy": false },
                "sections": []
            }),
            original_version: CURRENT_VERSION,
            import_warnings: Vec::new(),
            warnings: Vec::new(),
        }
    }

    fn validate(&mut self) -> Result<(), ProjectError> {
        projection::add_defaults(manifest_object(&mut self.manifest)?);
        self.warnings = self.import_warnings.clone();
        self.warnings.extend(projection::inspect(self)?);
        Ok(())
    }

    /// Resolves a bundle-relative file without consulting external sample directories.
    pub fn resolve_bundle_file(&self, reference: &str) -> Result<PathBuf, ProjectError> {
        let path = reference_path(reference)?;
        if path.is_absolute() {
            return Err(ProjectError::UnsafeReference(path));
        }
        self.bundle
            .as_ref()
            .ok_or(ProjectError::MissingSample(path.clone()))?
            .resolve(&path)
    }
}

impl Default for ProjectDocument {
    fn default() -> Self {
        Self::new()
    }
}

fn search_roots(roots: &[PathBuf]) -> Result<Vec<SearchRoot>, ProjectError> {
    roots.iter().map(|path| SearchRoot::new(path)).collect()
}

fn version(root: &Map<String, Value>) -> Result<u32, ProjectError> {
    let version = match root.get("formatVersion") {
        None | Some(Value::Null) => 1,
        Some(value) => value.as_u64().ok_or_else(|| {
            ProjectError::InvalidManifest("formatVersion must be a positive integer".into())
        })?,
    };
    if !(1..=u64::from(CURRENT_VERSION)).contains(&version) {
        return Err(ProjectError::UnsupportedVersion(version));
    }
    Ok(version as u32)
}

fn manifest_object(manifest: &mut Value) -> Result<&mut Map<String, Value>, ProjectError> {
    manifest
        .as_object_mut()
        .ok_or_else(|| ProjectError::InvalidManifest("project.json must contain an object".into()))
}

fn transport_defaults() -> Value {
    json!({ "bpm": 120.0, "masterVolume": 1.0, "timeSigNumerator": 4, "timeSigDenominator": 4 })
}

fn legacy_sections(bundle: &SearchRoot) -> Result<Option<Value>, ProjectError> {
    let path = match bundle.resolve(Path::new("sections.json")) {
        Ok(path) => path,
        Err(error) if is_missing(&error) => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut sections = json::read(&path)?;
    if sections.is_null() {
        return Ok(None);
    }
    let items = sections.as_array_mut().ok_or_else(|| {
        ProjectError::InvalidManifest("sections.json must contain an array".into())
    })?;
    for item in items {
        let section = item.as_object_mut().ok_or_else(|| {
            ProjectError::InvalidManifest("sections.json entries must be objects".into())
        })?;
        for (legacy, current) in [("Start", "start"), ("Length", "length"), ("Name", "name")] {
            if !section.contains_key(current)
                && let Some(value) = section.remove(legacy)
            {
                section.insert(current.into(), value);
            }
        }
    }
    projection::validate_sections(&sections)?;
    Ok(Some(sections))
}
