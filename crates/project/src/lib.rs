// SPDX-License-Identifier: AGPL-3.0-only

mod freeze_links;
pub use freeze_links::{FREEZE_LINKS_SIDECAR, LEGACY_FREEZE_REVISION};
mod json;
mod local_names;
pub use local_names::{is_local_name, mark_local_name};
mod locked_file;
pub use locked_file::LockedFile;
mod midi_geometry;
mod midi_map;
pub use midi_geometry::{MidiNoteGeometry, MidiNoteValues, NoteSpanReader};
pub use midi_map::{CONTROLLER_OVERRIDES_SIDECAR, MIDI_MAP_SIDECAR, midi_track_fields};
mod note_starts;
mod pattern_rows;
pub use pattern_rows::{
    PATTERN_ROWS_SIDECAR, PatternRow, PatternRowEdit, PatternRowsWrite, PatternScale, PatternTrack,
};
mod paths;
pub use paths::{StagedAudioBacking, plugin_state_reference, sample_reference};
mod plugin_preview;
mod prepared_audio;
pub use prepared_audio::{PreparedAudio, PreparedAudioInfo, StagedWav, StreamedAudio};
mod project_key;
mod projection;
pub use project_key::ProjectKey;
mod scripting;
pub use scripting::{MAX_CUSTOM_SAMPLE_BYTES, ScriptSidecarRebase};
mod soundfont;
pub use soundfont::ImportedSoundFont;
mod staged_state;
pub use staged_state::{MAX_RACK_STATE_BYTES, MAX_STATE_BYTES, MAX_STRATA_STATE_BYTES};

pub use note_starts::{NoteStartValue, NoteStarts};
mod tempo;
pub mod vst3_identity;
mod wavetable;
#[cfg(windows)]
pub mod windows_files;

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ndms_media::{Audio, DiskAudio};
use paths::{SearchRoot, is_missing, reference_path};
use serde_json::{Map, Value, json};
use staged_state::{StagedPluginState, StagedState, verify_contents};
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
    #[error("cannot edit Pattern metadata: {0}")]
    InvalidPatternRows(String),
    #[error("reference leaves its permitted directory or is invalid: {0}")]
    UnsafeReference(PathBuf),
    #[error("expected a directory: {0}")]
    NotDirectory(PathBuf),
    #[error("expected a regular file: {0}")]
    NotFile(PathBuf),
    #[error("sample could not be found in the permitted directories: {0}")]
    MissingSample(PathBuf),
    #[error("plugin state must contain 1 to {maximum} bytes, found {size}")]
    PluginStateSize { size: usize, maximum: usize },
    #[error("different plugin state already exists at the content name {0}")]
    PluginStateCollision(String),
}

impl ProjectError {
    fn io(path: &Path, source: io::Error) -> Self {
        Self::Io {
            path: path.to_path_buf(),
            source,
        }
    }
}

/// Position of a Grain voice in a prepared track or one nested Drum Rack.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct RackGrainAddress {
    pub track: usize,
    pub drum: Option<usize>,
    pub chain: usize,
}

#[derive(Debug, Clone)]
pub struct RackGrainSource {
    pub audio: Arc<Audio>,
    pub root: i32,
}

#[derive(Debug, Clone)]
struct SampleFile {
    root: SearchRoot,
    path: PathBuf,
    decoded: Option<(Arc<Audio>, u16)>,
    disk: Option<Arc<DiskAudio>>,
    private_directory: Option<Arc<tempfile::TempDir>>,
    import: Option<Arc<StagedAudioBacking>>,
}

#[derive(Debug, Clone)]
pub struct ProjectDocument {
    bundle: Option<SearchRoot>,
    sample_roots: Vec<SearchRoot>,
    sample_files: Vec<SampleFile>,
    soundfonts: Arc<[ImportedSoundFont]>,
    prepared_audio: BTreeMap<PathBuf, PreparedAudio>,
    staged_states: BTreeMap<String, StagedPluginState>,
    state_directory: Option<Arc<tempfile::TempDir>>,
    staged_scripts: BTreeMap<String, StagedState>,
    removed_script_items: BTreeSet<String>,
    removed_meter_markers: Vec<Value>,
    manifest: note_starts::NoteManifest,
    pattern_rows: pattern_rows::PatternRows,
    freeze_links: freeze_links::FreezeSidecar,
    midi_map: midi_map::MidiMap,
    controller_overrides: midi_map::MidiMap,
    // Holding another Arc to the original manifest would force a full copy on note edits.
    source_digest: Option<[u8; 32]>,
    // Valid only while the session proves the original track and audio clip ID order.
    source_audio_order: bool,
    midi_geometry: midi_geometry::MidiGeometry,
    rack_grain_sources: Arc<BTreeMap<RackGrainAddress, RackGrainSource>>,
    original_version: u32,
    import_warnings: Vec<String>,
    warnings: Arc<[String]>,
}

fn references(value: &Value, reference: &str) -> bool {
    match value {
        Value::String(value) => value == reference,
        Value::Object(entries) => entries.values().any(|value| references(value, reference)),
        Value::Array(entries) => entries.iter().any(|value| references(value, reference)),
        _ => false,
    }
}

impl ProjectDocument {
    /// Parses and migrates manifest bytes for read-only metadata without opening bundle files.
    pub fn inspect_manifest(bytes: &[u8]) -> Result<Value, ProjectError> {
        let mut manifest = json::parse(bytes).map_err(|source| ProjectError::Json {
            path: PathBuf::from("project.json"),
            source,
        })?;
        let root = manifest_object(&mut manifest)?;
        if version(root)? <= 33 {
            tempo::migrate(root, &mut Vec::new())?;
        }
        Ok(manifest)
    }

    pub fn open(path: &Path) -> Result<Self, ProjectError> {
        Self::open_with_roots(path, &[])
    }

    /// Opens a bundle with an ordered list of explicitly approved sample directories.
    pub fn open_with_roots(path: &Path, roots: &[PathBuf]) -> Result<Self, ProjectError> {
        let bundle = SearchRoot::new(path)?;
        let (mut manifest, source_digest) =
            json::read(&bundle.resolve(Path::new("project.json"))?)?;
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
        projection::add_defaults(root);
        let freeze_links = freeze_links::FreezeSidecar::open(&bundle, root);
        if matches!(freeze_links, freeze_links::FreezeSidecar::Opaque(_)) {
            import_warnings.push(
                "Could not verify freeze-links.json; its contents were left untouched".into(),
            );
        }
        let midi_map = midi_map::MidiMap::open(&bundle, MIDI_MAP_SIDECAR);
        let controller_overrides = midi_map::MidiMap::open(&bundle, CONTROLLER_OVERRIDES_SIDECAR);
        let sample_roots = search_roots(roots)?;
        let pattern_rows = pattern_rows::PatternRows::open(&bundle);
        let manifest = note_starts::NoteManifest::new(manifest);
        let mut document = Self {
            bundle: Some(bundle),
            sample_roots,
            sample_files: Vec::new(),
            soundfonts: Arc::default(),
            prepared_audio: BTreeMap::new(),
            staged_states: BTreeMap::new(),
            state_directory: None,
            staged_scripts: BTreeMap::new(),
            removed_script_items: BTreeSet::new(),
            removed_meter_markers: Vec::new(),
            pattern_rows,
            freeze_links,
            midi_map,
            controller_overrides,
            source_digest: Some(source_digest),
            source_audio_order: true,
            manifest,
            original_version,
            import_warnings,
            rack_grain_sources: Arc::default(),
            warnings: Arc::default(),
            midi_geometry: midi_geometry::MidiGeometry::default(),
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

    /// Attach the host's current SoundFont permissions to this in-memory snapshot.
    pub fn with_imported_soundfonts(&self, soundfonts: Arc<[ImportedSoundFont]>) -> Self {
        Self {
            soundfonts,
            ..self.clone()
        }
    }

    pub fn imported_soundfont(&self, name: &Path) -> Option<&ImportedSoundFont> {
        self.soundfonts.iter().find(|source| source.matches(name))
    }

    /// Approves only the canonical absolute name of a regular file beneath the given root.
    pub fn with_sample_file(&self, root: &Path, file: &Path) -> Result<Self, ProjectError> {
        let root = SearchRoot::new(root)?;
        let file = if file.is_absolute() {
            root.resolve_absolute(file)
                .ok_or_else(|| ProjectError::UnsafeReference(file.to_path_buf()))??
        } else {
            root.resolve(file)?
        };
        let import = self.staged_wav(&file).cloned();
        if let Some(identity) = &import {
            identity.check_backing()?;
        }
        let mut document = self.clone();
        document.sample_files.retain(|entry| entry.path != file);
        document.sample_files.push(SampleFile {
            root,
            path: file,
            decoded: None,
            disk: None,
            private_directory: None,
            import,
        });
        document.validate()?;
        Ok(document)
    }

    pub fn staged_wav(&self, file: &Path) -> Option<&Arc<StagedAudioBacking>> {
        self.sample_files
            .iter()
            .find(|entry| entry.path == file)?
            .import
            .as_ref()
    }

    /// Bind this import to the same private file at commit and on subsequent opens.
    pub fn with_staged_wav(
        &self,
        root: &Path,
        file: &Path,
    ) -> Result<(Self, Arc<StagedAudioBacking>, std::fs::File), ProjectError> {
        let mut document = self.with_sample_file(root, file)?;
        let grant = document.sample_files.last_mut().expect("just granted");
        let (identity, file) = StagedAudioBacking::open(grant.path.clone())?;
        let identity = Arc::new(identity);
        grant.import = Some(Arc::clone(&identity));
        Ok((document, identity, file))
    }

    /// Retain a host's decoded sample for playback even if the source is later unlinked.
    pub fn with_resident_sample_file(
        &self,
        root: &Path,
        file: &Path,
        audio: Arc<Audio>,
        channels: u16,
    ) -> Result<Self, ProjectError> {
        if !(1..=2).contains(&channels) || audio.frames.is_empty() || audio.validate().is_err() {
            return Err(ProjectError::InvalidManifest(
                "invalid resident audio".into(),
            ));
        }
        let mut document = self.with_sample_file(root, file)?;
        document
            .sample_files
            .last_mut()
            .expect("just granted")
            .decoded = Some((audio, channels));
        Ok(document)
    }

    /// Playback retains PCM. File operations still validate the exact path independently.
    pub fn resident_sample(&self, path: &Path) -> Option<(&Arc<Audio>, u16)> {
        if let Some(staged) = self.prepared_audio(path) {
            return Some((staged.audio(), staged.channels()));
        }
        let grant = self
            .sample_files
            .iter()
            .find(|entry| entry.path.as_os_str() == path.as_os_str())?;
        grant
            .decoded
            .as_ref()
            .map(|(pcm, channels)| (pcm, *channels))
    }

    pub fn with_streamed_sample_file(
        &self,
        root: &Path,
        file: &Path,
        sample: Arc<DiskAudio>,
    ) -> Result<Self, ProjectError> {
        let mut document = self.with_sample_file(root, file)?;
        document.sample_files.last_mut().expect("just granted").disk = Some(sample);
        Ok(document)
    }

    pub fn streamed_sample(&self, path: &Path) -> Option<&Arc<DiskAudio>> {
        self.sample_files
            .iter()
            .find(|entry| entry.path == path)?
            .disk
            .as_ref()
    }

    /// Lists each approved root and the exact canonical sample path it grants.
    pub fn sample_files(&self) -> impl Iterator<Item = (&Path, &Path)> {
        self.sample_files
            .iter()
            .map(|entry| (entry.root.path(), entry.path.as_path()))
    }

    /// Copies plugin state into private storage and returns its bundle-relative content name.
    pub fn with_plugin_state(&self, bytes: &[u8]) -> Result<(Self, String), ProjectError> {
        self.with_plugin_state_within(bytes, MAX_STATE_BYTES)
    }

    /// Copies a state whose device allows more than [`MAX_STATE_BYTES`], such as Strata loops.
    pub fn with_plugin_state_within(
        &self,
        bytes: &[u8],
        maximum: usize,
    ) -> Result<(Self, String), ProjectError> {
        let (mut document, reference) = self.stage_plugin_state(bytes, false, maximum)?;
        document.validate()?;
        Ok((document, reference))
    }

    /// Stages a state using bounded in-memory storage when possible.
    /// The flag distinguishes a new staged entry from one that was already present.
    pub fn with_retained_plugin_state(
        &self,
        bytes: &[u8],
    ) -> Result<(Self, String, bool), ProjectError> {
        self.with_retained_plugin_state_within(bytes, MAX_STATE_BYTES)
    }

    /// Like [`Self::with_retained_plugin_state`], for a device with its own size limit.
    pub fn with_retained_plugin_state_within(
        &self,
        bytes: &[u8],
        maximum: usize,
    ) -> Result<(Self, String, bool), ProjectError> {
        let (mut document, reference) = self.stage_plugin_state(bytes, true, maximum)?;
        document.validate()?;
        let introduced = !self.staged_states.contains_key(&reference);
        Ok((document, reference, introduced))
    }

    /// Drops candidate-created states that have no references in the final manifest.
    pub fn prune_staged_plugin_states(
        &mut self,
        manifest: &Value,
        mut introduced: BTreeSet<String>,
    ) {
        fn keep_references(value: &Value, introduced: &mut BTreeSet<String>) {
            match value {
                Value::String(reference) => {
                    introduced.remove(reference);
                }
                Value::Object(entries) => {
                    for (key, value) in entries {
                        introduced.remove(key);
                        keep_references(value, introduced);
                    }
                }
                Value::Array(entries) => {
                    for value in entries {
                        keep_references(value, introduced);
                    }
                }
                _ => {}
            }
        }

        keep_references(manifest, &mut introduced);
        for reference in introduced {
            self.staged_states.remove(&reference);
        }
    }

    /// Replaces one manifest reference without retaining its superseded staged blob.
    pub fn with_replaced_plugin_state(
        &self,
        previous: Option<&str>,
        bytes: &[u8],
        update: impl FnOnce(&mut Value, &str),
    ) -> Result<Self, ProjectError> {
        let (mut document, reference) = self.stage_plugin_state(bytes, true, MAX_STATE_BYTES)?;
        let mut manifest = document.manifest().clone();
        update(&mut manifest, &reference);
        if let Some(previous) = previous
            && previous != reference
            && !references(&manifest, previous)
        {
            document.staged_states.remove(previous);
        }
        document.with_manifest(manifest)
    }

    fn stage_plugin_state(
        &self,
        bytes: &[u8],
        retain_bytes: bool,
        maximum: usize,
    ) -> Result<(Self, String), ProjectError> {
        let reference = StagedState::reference(bytes, maximum)?;
        if let Some(path) = self.state_on_disk(&reference)? {
            verify_contents(&path, bytes, bytes.len() as u64, &reference)?;
        }
        self.stage_blob(bytes, retain_bytes, reference)
    }

    fn stage_blob(
        &self,
        bytes: &[u8],
        retain_bytes: bool,
        reference: String,
    ) -> Result<(Self, String), ProjectError> {
        let mut document = self.clone();
        if let Some(state) = document.staged_states.get(&reference) {
            state.verify_input(bytes, &reference)?;
            if !retain_bytes {
                state.staged_file()?;
            }
        } else {
            let directory = match &document.state_directory {
                Some(directory) => Arc::clone(directory),
                None => {
                    let directory = StagedState::directory()?;
                    document.state_directory = Some(Arc::clone(&directory));
                    directory
                }
            };
            let staged = StagedPluginState::new(bytes, directory, retain_bytes)?;
            document.staged_states.insert(reference.clone(), staged);
        }
        Ok((document, reference))
    }

    /// Keeps the staged state of live instruments preserved when restoring a snapshot.
    pub fn inherit_staged_plugin_state(&mut self, source: &Self, reference: &str) {
        if let Some(state) = source.staged_states.get(reference) {
            self.staged_states
                .entry(reference.to_owned())
                .or_insert_with(|| state.clone());
        }
    }

    /// Returns the private path for a staged reference. Only missing entries return Ok(None).
    pub fn staged_plugin_state(&self, reference: &str) -> Result<Option<&Path>, ProjectError> {
        self.staged_states
            .get(reference)
            .map(|state| state.staged_file().map(StagedState::path))
            .transpose()
    }

    /// Returns the immutable input for a small staged replacement when retained.
    pub fn staged_plugin_bytes(&self, reference: &str) -> Option<&[u8]> {
        self.staged_states.get(reference)?.bytes()
    }

    /// The song names this state file, and its folder no longer has it.
    pub fn lacks_state_file(&self, reference: &str) -> bool {
        self.bundle.is_some()
            && !self.staged_states.contains_key(reference)
            && matches!(self.state_on_disk(reference), Ok(None))
    }

    /// Yields one result per reference, including failures to write a retained state.
    pub fn staged_plugin_states(
        &self,
    ) -> impl Iterator<Item = Result<(&str, &Path), ProjectError>> {
        self.staged_states
            .iter()
            .map(|(reference, state)| Ok((reference.as_str(), state.staged_file()?.path())))
    }

    /// Replaces exact sample grants and shares plugin state from another snapshot.
    pub fn with_ephemeral_assets_from(&self, source: &Self) -> Result<Self, ProjectError> {
        self.with_ephemeral_assets_for_rebase(source, None, None)
    }

    /// Rebase a snapshot whose bundle was moved to `previous` by an in-place save.
    pub fn with_ephemeral_assets_from_previous_bundle(
        &self,
        source: &Self,
        previous: &Path,
    ) -> Result<Self, ProjectError> {
        self.with_ephemeral_assets_for_rebase(source, Some(previous), None)
    }

    /// Rebase one snapshot using the sidecar reads shared by the current save.
    pub fn with_ephemeral_assets_for_rebase(
        &self,
        source: &Self,
        previous: Option<&Path>,
        mut rebase: Option<&mut ScriptSidecarRebase>,
    ) -> Result<Self, ProjectError> {
        let moved_source;
        let source = if let Some(previous) = previous {
            let mut moved = source.clone();
            moved.bundle = Some(SearchRoot::new(previous)?);
            moved_source = moved;
            &moved_source
        } else {
            source
        };
        for (reference, state) in &source.staged_states {
            if let Some(path) = self.state_on_disk(reference)? {
                state.verify_against(&path, reference)?;
            }
        }
        let mut document = self.clone();
        document.sample_files.clone_from(&source.sample_files);
        document.prepared_audio.clone_from(&source.prepared_audio);
        document.staged_states.clone_from(&source.staged_states);
        document.state_directory.clone_from(&source.state_directory);
        document
            .removed_meter_markers
            .clone_from(&source.removed_meter_markers);
        document.rebase_script_sidecars(source, rebase.as_deref_mut())?;
        document.validate()?;
        if previous.is_some() {
            document.reconcile_script_edits(self, source, rebase)?;
        }
        Ok(document)
    }

    /// Records an explicit deletion of a time-signature marker. Its unknown fields leave
    /// the project with it, even when another marker takes its bar.
    pub fn with_meter_marker_removal(&self, marker: Value) -> Self {
        let mut document = self.clone();
        document.removed_meter_markers.push(marker);
        document
    }

    /// Lists explicit marker deletions for the save transaction.
    pub fn removed_meter_markers(&self) -> &[Value] {
        &self.removed_meter_markers
    }

    /// Attaches in-memory samples to a playback copy. Native project and rack
    /// formats carry no external Grain sample field for these leaves.
    pub fn set_rack_grain_sources(&mut self, sources: BTreeMap<RackGrainAddress, RackGrainSource>) {
        self.rack_grain_sources = Arc::new(sources);
    }

    pub fn rack_grain_source(&self, address: RackGrainAddress) -> Option<&RackGrainSource> {
        self.rack_grain_sources.get(&address)
    }

    pub fn manifest(&self) -> &Value {
        self.manifest.raw()
    }

    /// Identifies the exact manifest used to address tracks and devices in a recording journal.
    pub fn manifest_digest(&self) -> Result<[u8; 32], serde_json::Error> {
        use sha2::{Digest, Sha256};
        Ok(Sha256::digest(serde_json::to_vec(self.manifest())?).into())
    }

    pub fn project_key(&self) -> Option<ProjectKey> {
        self.manifest()["transport"]["key"]
            .as_str()
            .and_then(ProjectKey::parse)
    }

    pub fn original_version(&self) -> u32 {
        self.original_version
    }

    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    /// Arrangement audio sample references in track and clip order.
    pub fn arrangement_sample_references(&self) -> impl Iterator<Item = &str> {
        self.manifest()["tracks"]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|track| track["audioClips"].as_array().into_iter().flatten())
            .map(|clip| clip["sample"].as_str().unwrap_or_default())
    }

    /// Resolves a relative reference against the bundle and then the approved sample roots.
    /// Absolute references must match an exact grant or be beneath an approved sample root.
    pub fn resolve_sample(&self, reference: &str) -> Result<PathBuf, ProjectError> {
        if let Some(SampleFile {
            root,
            path: file,
            import,
            ..
        }) = self
            .sample_files
            .iter()
            .find(|entry| entry.path.as_os_str() == Path::new(reference).as_os_str())
        {
            let resolved = root
                .resolve_absolute(file)
                .ok_or_else(|| ProjectError::UnsafeReference(file.clone()))??;
            if resolved.as_os_str() != file.as_os_str() {
                return Err(ProjectError::UnsafeReference(file.clone()));
            }
            if let Some(import) = import {
                import.check_backing()?;
            }
            return Ok(resolved);
        }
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

    pub fn pattern_rows(&self, track_index: usize) -> PatternTrack {
        self.pattern_rows.track(track_index)
    }

    pub fn pattern_last_picked(&self) -> Option<&str> {
        self.pattern_rows.last_picked()
    }

    pub fn has_pattern_rows_sidecar(&self) -> bool {
        self.pattern_rows.present()
    }

    pub fn same_track_sidecars(&self, other: &Self) -> bool {
        self.same_pattern_rows(other)
            && self.midi_map_rows() == other.midi_map_rows()
            && self.same_controller_overrides(other)
    }

    pub fn same_pattern_rows(&self, other: &Self) -> bool {
        self.pattern_rows.same_value(&other.pattern_rows)
    }

    /// Edits the currently mapped track slot in a session candidate.
    pub fn edit_pattern_rows(
        &mut self,
        index: usize,
        edit: &PatternRowEdit,
    ) -> Result<(), ProjectError> {
        self.pattern_rows.edit(index, edit)
    }

    /// Remap by the session's stable track IDs before accepting its replacement manifest.
    pub fn remap_pattern_rows(
        &mut self,
        positions: &[Option<usize>],
        new_count: usize,
    ) -> Result<(), ProjectError> {
        self.pattern_rows.remap(positions, new_count)
    }

    /// Copy exact Pattern metadata into newly inserted track slots.
    pub fn copy_pattern_rows_from(
        &mut self,
        source: &Self,
        positions: &[Option<usize>],
    ) -> Result<(), ProjectError> {
        self.pattern_rows.copy_from(&source.pattern_rows, positions)
    }

    /// Keep this bundle's source metadata and use the historical snapshot's desired rows.
    pub fn rebase_pattern_rows(&mut self, historical: &Self) {
        self.pattern_rows.rebase(&historical.pattern_rows);
    }

    /// The staged source must still match the pattern data and tracks we loaded.
    /// Only a session-mapped layout can replace positional metadata.
    pub fn pattern_rows_save_plan(
        &self,
        staged_source: Option<&Self>,
    ) -> Result<(bool, PatternRowsWrite<'_>), ProjectError> {
        let managed = self.pattern_rows.manages_layout();
        let updated = self.pattern_rows.write_plan();
        if updated != PatternRowsWrite::Keep && !managed {
            return Err(ProjectError::InvalidPatternRows(
                "track layout is unverified".into(),
            ));
        }
        if let Some(source) = staged_source
            && (!self.pattern_rows.same_source(&source.pattern_rows)
                || (managed && self.source_digest != source.source_digest))
        {
            return Err(ProjectError::InvalidPatternRows(
                "source sidecar or track layout changed".into(),
            ));
        }
        Ok((managed, updated))
    }

    /// Validates a v39 replacement in the same bundle and sample directories.
    pub fn with_manifest(&self, manifest: Value) -> Result<Self, ProjectError> {
        let mut document = self.with_session_manifest(manifest)?;
        if self.manifest().get("tracks") != document.manifest().get("tracks") {
            if document.has_pattern_rows_sidecar() {
                document.pattern_rows.unverified_layout = true;
            }
            if !document.midi_map_rows().is_empty() {
                document.midi_map.unverified_layout = true;
            }
            if document.controller_overrides.current.is_some() {
                document.controller_overrides.unverified_layout = true;
            }
        }
        Ok(document)
    }

    /// Replacement from a session candidate that already mapped Pattern track slots.
    pub fn with_session_manifest(&self, manifest: Value) -> Result<Self, ProjectError> {
        let mut document = self.with_same_audio_order(manifest)?;
        if self.manifest()["tracks"] != document.manifest()["tracks"] {
            document.source_audio_order = false;
        }
        Ok(document)
    }

    pub fn has_source_audio_order(&self, source: &Self) -> bool {
        self.source_audio_order && self.source_digest == source.source_digest
    }

    /// Session-only replacement after verifying the same ordered TrackIds and audio ClipIds.
    pub fn with_same_audio_order(&self, mut manifest: Value) -> Result<Self, ProjectError> {
        let root = manifest_object(&mut manifest)?;
        if version(root)? != CURRENT_VERSION {
            return Err(ProjectError::InvalidManifest(
                "edits must use project format v39".into(),
            ));
        }
        projection::add_defaults(root);
        let mut document = Self {
            bundle: self.bundle.clone(),
            sample_roots: self.sample_roots.clone(),
            sample_files: self.sample_files.clone(),
            soundfonts: Arc::clone(&self.soundfonts),
            prepared_audio: self.prepared_audio.clone(),
            staged_states: self.staged_states.clone(),
            state_directory: self.state_directory.clone(),
            staged_scripts: self.staged_scripts.clone(),
            removed_script_items: self.removed_script_items.clone(),
            removed_meter_markers: self.removed_meter_markers.clone(),
            manifest: note_starts::NoteManifest::new(manifest),
            pattern_rows: self.pattern_rows.clone(),
            freeze_links: self.freeze_links.clone(),
            midi_map: self.midi_map.clone(),
            controller_overrides: self.controller_overrides.clone(),
            source_digest: self.source_digest,
            source_audio_order: self.source_audio_order,
            original_version: self.original_version,
            import_warnings: self.import_warnings.clone(),
            rack_grain_sources: self.rack_grain_sources.clone(),
            warnings: Arc::default(),
            midi_geometry: midi_geometry::MidiGeometry::default(),
        };
        document.validate()?;
        Ok(document)
    }

    pub fn new() -> Self {
        Self {
            bundle: None,
            sample_roots: Vec::new(),
            sample_files: Vec::new(),
            soundfonts: Arc::default(),
            prepared_audio: BTreeMap::new(),
            staged_states: BTreeMap::new(),
            state_directory: None,
            staged_scripts: BTreeMap::new(),
            removed_script_items: BTreeSet::new(),
            removed_meter_markers: Vec::new(),
            pattern_rows: Default::default(),
            freeze_links: Default::default(),
            midi_map: Default::default(),
            controller_overrides: Default::default(),
            source_digest: None,
            source_audio_order: false,
            manifest: note_starts::NoteManifest::new(json!({
                "formatVersion": CURRENT_VERSION,
                "app": "Nota",
                "transport": transport_defaults(),
                "tracks": [],
                "master": { "devices": [] },
                "masterVolumeAutomation": [],
                "mixer": { "panLaw": "balance", "panLawLegacy": false },
                "sections": []
            })),
            original_version: CURRENT_VERSION,
            import_warnings: Vec::new(),
            rack_grain_sources: Arc::default(),
            warnings: Arc::default(),
            midi_geometry: midi_geometry::MidiGeometry::default(),
        }
    }

    fn validate(&mut self) -> Result<(), ProjectError> {
        let mut warnings = self.import_warnings.clone();
        warnings.extend(projection::inspect(self)?);
        self.warnings = warnings.into();
        Ok(())
    }

    fn validate_bundle_file(&self, reference: &str) -> Result<(), ProjectError> {
        if let Some(state) = self.staged_states.get(reference) {
            return state.validate();
        }
        self.resolve_bundle_file(reference).map(drop)
    }

    /// Resolves an exact staged state or a bundle file without consulting sample grants.
    pub fn resolve_bundle_file(&self, reference: &str) -> Result<PathBuf, ProjectError> {
        if let Some(state) = self.staged_states.get(reference) {
            return state.staged_file()?.resolve();
        }
        if let Some(script) = self.staged_scripts.get(reference) {
            return script.resolve();
        }
        let path = reference_path(reference)?;
        if path.is_absolute() {
            return Err(ProjectError::UnsafeReference(path));
        }
        self.bundle
            .as_ref()
            .ok_or(ProjectError::MissingSample(path.clone()))?
            .resolve(&path)
    }

    fn state_on_disk(&self, reference: &str) -> Result<Option<PathBuf>, ProjectError> {
        let Some(bundle) = self.bundle.as_ref() else {
            return Ok(None);
        };
        match bundle.resolve(Path::new(reference)) {
            Ok(path) => Ok(Some(path)),
            Err(error) if is_missing(&error) => Ok(None),
            Err(error) => Err(error),
        }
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
    let (mut sections, _) = json::read(&path)?;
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
