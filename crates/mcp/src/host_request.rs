// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::sync::{
    Arc, Mutex, OnceLock,
    atomic::{AtomicBool, Ordering},
};

pub use ndms_session::SessionAction;
use ndms_session::{Stamp, TrackId};
use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::oneshot;

use crate::local_catalog::LocalCatalogs;
use crate::protocol;

const MAX_DOWNLOAD_BATCH: usize = 32;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum SessionActionKind {
    LaunchScene,
    LaunchSlot,
    ReleaseSlot,
    StopSlot,
    StopScene,
    StopAll,
    LaunchSlotVelocity,
    CancelScene,
    CancelSlot,
    BackToArrangement,
}

impl SessionActionKind {
    pub(crate) fn from_tool(name: &str) -> Option<Self> {
        Some(match name {
            "launch_scene" => Self::LaunchScene,
            "launch_slot" => Self::LaunchSlot,
            "release_slot" => Self::ReleaseSlot,
            "stop_slot" => Self::StopSlot,
            "stop_scene" => Self::StopScene,
            "stop_all_session" => Self::StopAll,
            "cancel_scene_launch" => Self::CancelScene,
            "cancel_slot_launch" => Self::CancelSlot,
            "back_to_arrangement" => Self::BackToArrangement,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RecorderAction {
    CaptureScene { at: usize },
    RetryTake,
    SetLoopRecordMode { replace: bool },
    RecordSlot { track: TrackId, scene: usize },
    RecordScene { scene: usize },
    StopSlot { track: TrackId },
    Stop,
    StopTransport,
}

impl RecorderAction {
    /// Use the same receipt for local scripts and remote recorder requests.
    pub fn receipt(self, outcome: HostOutcome) -> Result<Value, String> {
        encode_outcome(&HostAction::Recorder(self), outcome)
    }

    fn tool(name: &str) -> bool {
        matches!(
            name,
            "capture_scene"
                | "retry_take"
                | "set_loop_record_mode"
                | "record_session_slot"
                | "record_session_scene"
                | "stop_session_record_slot"
                | "stop_session_record"
        )
    }

    fn parse(name: &str, args: &Value) -> Result<Self, String> {
        let track = || crate::tools::track_id(args);
        let scene = || crate::tools::index(args, "scene");
        Ok(match name {
            "capture_scene" => Self::CaptureScene {
                at: crate::tools::index(args, "at")?,
            },
            "retry_take" => Self::RetryTake,
            "set_loop_record_mode" => Self::SetLoopRecordMode {
                replace: args["replace"]
                    .as_bool()
                    .ok_or("replace must be a boolean")?,
            },
            "record_session_slot" => Self::RecordSlot {
                track: track()?,
                scene: scene()?,
            },
            "record_session_scene" => Self::RecordScene { scene: scene()? },
            "stop_session_record_slot" => Self::StopSlot { track: track()? },
            "stop_session_record" => Self::Stop,
            _ => return Err("Unknown recording operation".into()),
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExportKind {
    Master,
    Stems,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExportFormat {
    Wav,
    Flac,
    Mp3,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExportDepth {
    Pcm16,
    Pcm24,
    Float32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ExportRequest {
    pub kind: ExportKind,
    /// A single name for the owner's picker. It never identifies a destination on its own.
    pub suggested_name: String,
    pub start_beat: f64,
    pub total_beats: f64,
    pub format: ExportFormat,
    pub depth: ExportDepth,
    pub bitrate_kbps: u16,
}

impl ExportRequest {
    /// The mix picker adds the selected format's extension.
    pub fn mix_title(&self) -> &str {
        if let Some((title, ext)) = self.suggested_name.rsplit_once('.')
            && ["wav", "flac", "mp3"]
                .iter()
                .any(|known| ext.eq_ignore_ascii_case(known))
        {
            return title;
        }
        &self.suggested_name
    }
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DownloadSource {
    Skills,
    Plugins,
    Packs,
}

impl DownloadSource {
    fn parse(args: &Value) -> Result<Self, String> {
        match args["source"]
            .as_str()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "skills" => Ok(Self::Skills),
            "plugins" => Ok(Self::Plugins),
            "packs" => Ok(Self::Packs),
            _ => Err("Use skills, plugins, or packs".into()),
        }
    }

    fn group(self) -> &'static str {
        match self {
            Self::Skills => "skills",
            Self::Plugins => "plugins",
            Self::Packs => "library",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadEntry {
    pub source: DownloadSource,
    pub id: String,
    pub name: String,
    pub version: String,
    pub installed_version: Option<String>,
    pub available: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DownloadCatalog {
    entries: Vec<DownloadEntry>,
    stale: bool,
}

impl DownloadCatalog {
    pub(crate) fn offers_script_download(&self, name: &str, tools: &crate::Toolsets) -> bool {
        !self.stale
            && self.entries.iter().any(|entry| {
                entry.source != DownloadSource::Plugins
                    && tools.includes(entry.source.group())
                    && if name == "install_downloads" {
                        entry.available
                    } else {
                        entry.installed_version.is_some()
                    }
            })
    }

    pub fn new(entries: Vec<DownloadEntry>, stale: bool) -> io::Result<Self> {
        let mut keys = BTreeSet::new();
        if entries.len() > 4096
            || !entries.iter().all(|entry| {
                opaque_token(&entry.id)
                    && display_name(&entry.name, 160)
                    && opaque_token(&entry.version)
                    && entry.installed_version.as_deref().is_none_or(opaque_token)
                    && keys.insert((entry.source, entry.id.as_str()))
            })
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid approved download catalog",
            ));
        }
        Ok(Self { entries, stale })
    }

    pub(crate) fn query(&self, args: &Value, toolsets: &crate::Toolsets) -> Result<Value, String> {
        download_list(&self.entries, self.stale, args, |s| {
            toolsets.includes(s.group())
        })
    }

    pub(crate) fn for_scripts(&self, tools: &crate::Toolsets) -> Option<ScriptDownloads> {
        let sources: Vec<_> = [
            DownloadSource::Skills,
            DownloadSource::Plugins,
            DownloadSource::Packs,
        ]
        .into_iter()
        .filter(|s| tools.includes(s.group()))
        .collect();
        if sources.is_empty() {
            return None;
        }
        Some(ScriptDownloads {
            entries: self
                .entries
                .iter()
                .filter(|e| sources.contains(&e.source))
                .cloned()
                .collect(),
            sources,
            stale: self.stale,
        })
    }
}

#[derive(Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ScriptDownloads {
    sources: Vec<DownloadSource>,
    entries: Vec<DownloadEntry>,
    stale: bool,
}

impl ScriptDownloads {
    pub(crate) fn query(&self, args: &Value) -> Result<Value, String> {
        download_list(&self.entries, self.stale, args, |s| {
            self.sources.contains(&s)
        })
    }
}

fn download_list(
    entries: &[DownloadEntry],
    stale: bool,
    args: &Value,
    enabled: impl FnOnce(DownloadSource) -> bool,
) -> Result<Value, String> {
    let source = DownloadSource::parse(args)?;
    if !enabled(source) {
        return Err("The download source is disabled by the selected toolsets".into());
    }
    if args["refresh"] == true {
        return Err("Refresh the catalog in the desktop to publish updated entries".into());
    }
    let filter = args["filter"].as_str().unwrap_or_default();
    if filter.len() > 128 {
        return Err("Catalog filter exceeds 128 bytes".into());
    }
    let filter = filter.to_lowercase();
    let matching: Vec<_> = entries
        .iter()
        .filter(|entry| {
            entry.source == source
                && (entry.id.to_lowercase().contains(&filter)
                    || entry.name.to_lowercase().contains(&filter))
        })
        .collect();
    let more: Vec<_> = matching
        .iter()
        .skip(8)
        .take(24)
        .map(|entry| &entry.id)
        .collect();
    let hint = (matching.len() > 8).then_some("Use a name or id filter for a shorter listing");
    Ok(
        json!({"total":matching.len(),"stale":stale,"items":&matching[..matching.len().min(8)],
            "more":(!more.is_empty()).then_some(more),"hint":hint}),
    )
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DownloadOperation {
    Install { update: bool },
    Remove,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DownloadRequest {
    pub source: DownloadSource,
    pub ids: Vec<String>,
    pub operation: DownloadOperation,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DownloadStatus {
    Installed,
    Updated,
    Removed,
    Skipped,
    Failed,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct DownloadResult {
    pub id: String,
    pub status: DownloadStatus,
}

#[derive(Clone, Debug, PartialEq)]
pub enum HostAction {
    DeviceAction(crate::DeviceActionRequest),
    Analysis(crate::AnalysisAction),
    Session(SessionAction),
    Recorder(RecorderAction),
    Export(ExportRequest),
    Downloads(DownloadRequest),
    SampleLoad(crate::SampleLoadRequest),
    Multisample(crate::MultisampleRequest),
    MosaicImport(crate::MosaicImportRequest),
    FactoryKit(crate::FactoryKitRequest),
    ProjectHistory(crate::ProjectHistoryAction),
    Appearance(crate::AppearanceAction),
    Theme(crate::ThemeAction),
    FilePreview(crate::FilePreviewAction),
    RhythmAudition(crate::RhythmAudition),
    SavePreset(crate::PresetSave),
    MosaicPack(crate::MosaicPackAction),
    ScriptDraft(crate::ScriptDraft),
    PluginEditor(crate::PluginEditorAction),
    PluginParameters(Box<crate::PluginParameterRequest>),
    Controller(crate::ControllerAction),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TakeRetryResult {
    None,
    Arrangement,
    Session,
    Failed,
}

#[derive(Clone, Debug, PartialEq)]
pub enum HostOutcome {
    SessionDone,
    PluginEditorDone,
    SessionCancelled(bool),
    RecorderDone,
    RecorderTrack(Option<TrackId>),
    TakeRetried(TakeRetryResult),
    ExportedMaster { receipt: String },
    ExportedStems { count: u32 },
    Downloads(Vec<DownloadResult>),
    UserToolDrafted(String),
    ToolPatchDrafted(String),
    DeviceDrafted,
    MosaicChainMissing,
    ScriptDraftRejected(String),
    Controller(Value),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HostRequestError {
    Denied,
    Disconnected,
    Unavailable,
    UnsavedChanges,
    StaleHistory,
    NoAnalysisNotes,
    AnalysisSourceChanged,
    NoLevelMeasurement,
    PresetLibraryFull,
    TakeNotAdded,
    LoopNotStored,
    Failed,
}

impl HostRequestError {
    pub fn message(self) -> &'static str {
        match self {
            Self::Denied => "The project owner declined the request",
            Self::Disconnected => "The request is no longer active",
            Self::Unavailable => "The requested operation is unavailable in the project owner",
            Self::UnsavedChanges => "The project has unsaved changes",
            Self::StaleHistory => {
                "Project history changed after publication. Refresh history and retry."
            }
            Self::NoAnalysisNotes => "No notes were found in that audio clip",
            Self::AnalysisSourceChanged => "The clip changed while separating its stems",
            Self::NoLevelMeasurement => "Nota Level has no measurement to match yet",
            Self::PresetLibraryFull => "The shared Browser preset library is full",
            Self::TakeNotAdded => {
                "Playback stopped, but the take was not added to the project. The owner can review its recovery journal."
            }
            Self::LoopNotStored => {
                "Playback stopped, but the Strata loop was not stored in the project."
            }
            Self::Failed => "The project owner could not complete the request",
        }
    }
}

type MidiEffectReader = dyn Fn(
        &ndms_session::ProjectSession,
        TrackId,
        usize,
    ) -> Option<ndms_midi_effects::MidiEffectObserver>
    + Send
    + Sync;

pub(crate) type MidiEffectView = (Stamp, Arc<MidiEffectReader>);

type InstrumentReader = dyn Fn(&ndms_session::ProjectSession, TrackId) -> Option<ndms_instruments::InstrumentScope>
    + Send
    + Sync;

/// Scopes of the top-level instruments in the running graph.
#[derive(Clone)]
pub(crate) struct InstrumentView {
    pub stamp: Stamp,
    pub playing: bool,
    pub sample_rate: u32,
    pub read: Arc<InstrumentReader>,
}

#[derive(Clone, Default)]
pub(crate) struct HostPublications {
    pub midi_effects: Option<MidiEffectView>,
    pub instruments: Option<InstrumentView>,
    /// Files loaded and in total for the Mosaic whose graph is being prepared.
    pub mosaic_loading: Option<(Stamp, TrackId, [usize; 2])>,
    pub version: u64,
    pub live_lease: Arc<()>,
    pub midi_edit_lease: Arc<()>,
    pub script_catalogs: Option<u64>,
    pub script_user_preset_edits: Option<u64>,
    pub script_plugin_edits: Option<u64>,
    pub script_hosted_automation: Option<u64>,
    pub script_controllers: Option<u64>,
    pub script_output: Option<(u64, crate::SelectedMidiOutput, crate::ScriptMidiAccess)>,
    pub controllers: crate::ControllerGrants,
    pub effect_readings: Option<Arc<crate::tools::device::EffectReadings>>,
    pub device_actions_generation: Option<u64>,
    pub session: BTreeSet<SessionActionKind>,
    pub analysis_generation: Option<u64>,
    pub models: Option<crate::ApprovedModelInventory>,
    pub recorder: bool,
    pub take_controls: bool,
    pub export: bool,
    pub appearance_changes: bool,
    pub appearance_view: Option<crate::AppearanceView>,
    pub appearance_lease: Arc<()>,
    pub theme_templates: Option<Arc<crate::ThemeTemplates>>,
    pub user_theme_view: Option<crate::UserThemeView>,
    pub theme_preview: Option<String>,
    pub theme_save: bool,
    pub rhythm_audition_generation: Option<u64>,
    pub theme_render: bool,
    pub file_preview: Option<Arc<crate::preview::FilePreviewAssets>>,
    pub system_fonts: Option<Arc<[String]>>,
    pub preset_save: bool,
    pub mosaic_presets: Option<crate::mosaic_packs::Publication>,
    pub script_drafts: bool,
    pub user_presets: Option<Arc<crate::presets::UserPresets>>,
    pub mosaic_imports: BTreeMap<crate::MosaicImportFormat, (u64, crate::MosaicImportGrant)>,
    pub factory_kit_requests: bool,
    pub sample_generation: Option<u64>,
    pub sample_loads_revision: u64,
    pub sample_info: bool,
    pub sample_loads: std::collections::BTreeMap<String, String>,
    /// Shared folders whose samples a client may ask to load. The owner reviews every load.
    pub sample_folders: Option<Arc<crate::ApprovedSampleCatalog>>,
    pub sample_receipts:
        Arc<std::collections::BTreeMap<TrackId, Vec<crate::sample_load::SampleMetadataGrant>>>,
    pub download_install: bool,
    pub download_remove: bool,
    pub catalog: Option<Arc<DownloadCatalog>>,
    pub project_history: Option<Arc<crate::ProjectHistoryView>>,
    pub plugins: Option<Arc<crate::plugin_tools::PluginPublication>>,
    pub next_plugin_index: i32,
    pub automation: Option<Arc<crate::automation_controls::AutomationPublication>>,
}

impl HostPublications {
    /// A sample that a client may ask to load.
    pub(crate) fn loadable_sample(&self, path: &str) -> Option<crate::sample_load::Loadable> {
        if let Some(name) = self.sample_loads.get(path) {
            return Some(crate::sample_load::Loadable {
                reference: path.to_owned(),
                name: name.clone(),
                stored_name: name.clone(),
            });
        }
        let (reference, name) = self.sample_folders.as_ref()?.folder_sample(path)?;
        Some(crate::sample_load::Loadable {
            reference,
            name,
            // The song keeps no file name of the owner.
            stored_name: "Sample 1".into(),
        })
    }

    /// The shared name of a sample that was loaded under the current grant and saved as `stored`.
    pub(crate) fn loaded_sample_name(&self, reference: &str, stored: &str) -> Option<String> {
        match self.sample_loads.get(reference) {
            Some(name) => (name == stored).then(|| name.clone()),
            // Nota shows the file name without its ending (SampleProvenance.cs:29).
            None => {
                let name = self
                    .sample_folders
                    .as_ref()?
                    .folder_sample_name(reference)?;
                let stem = std::path::Path::new(&name).file_stem()?;
                Some(stem.to_string_lossy().into_owned())
            }
        }
    }

    fn multisample_references(&self, folder: &str) -> Result<Vec<String>, String> {
        if let Some(folders) = &self.sample_folders {
            return folders.folder_members(folder);
        }
        if folder != "published-samples" || self.sample_loads.is_empty() {
            return Err(
                "Use the published-samples collection explicitly shared by the project owner"
                    .into(),
            );
        }
        Ok(self.sample_loads.keys().cloned().collect())
    }

    pub(crate) fn set_script_catalogs(&mut self, generation: Option<u64>) {
        if self.script_catalogs != generation {
            self.catalog_changed();
            self.script_catalogs = generation;
            self.script_user_preset_edits = None;
            self.script_plugin_edits = None;
        }
    }

    pub(crate) fn set_script_plugin_edits(&mut self, generation: Option<u64>) {
        let generation = generation.filter(|&generation| self.script_catalogs == Some(generation));
        if self.script_plugin_edits != generation {
            self.live_lease = Arc::default();
            self.script_plugin_edits = generation;
        }
    }

    pub(crate) fn set_script_user_preset_edits(&mut self, generation: Option<u64>) {
        let generation = generation.filter(|&generation| {
            self.script_catalogs == Some(generation) && self.user_presets.is_some()
        });
        if self.script_user_preset_edits != generation {
            self.live_lease = Arc::default();
            self.script_user_preset_edits = generation;
        }
    }

    pub(crate) fn set_script_hosted_automation(&mut self, generation: Option<u64>) {
        if self.script_hosted_automation != generation {
            self.live_lease = Arc::default();
            self.script_hosted_automation = generation;
        }
    }

    pub(crate) fn set_automation(
        &mut self,
        next: Option<crate::automation_controls::AutomationPublication>,
    ) {
        if self.automation.as_deref() != next.as_ref() {
            if self.script_hosted_automation.is_some() {
                self.live_lease = Arc::default();
            }
            self.automation = next.map(Arc::new);
        }
    }

    pub(crate) fn catalog_changed(&mut self) {
        if self.script_catalogs.is_some() {
            self.live_lease = Arc::default();
        }
    }

    pub(crate) fn enabled(&self, name: &str) -> bool {
        if crate::ControllerAction::is_tool(name) {
            return self.controllers.enabled(name);
        }
        if let Some(kind) = SessionActionKind::from_tool(name) {
            return self.session.contains(&kind);
        }
        if matches!(name, "retry_take" | "set_loop_record_mode" | "stop") {
            return self.take_controls;
        }
        if let Some(kind) = crate::AnalysisKind::tool(name) {
            return self.analysis_generation.is_some()
                && self.models.is_some_and(|models| {
                    use crate::AssetStatus::Verified;
                    models.runtime == Verified
                        && match kind {
                            crate::AnalysisKind::Stems => models.ht_demucs,
                            _ => models.basic_pitch,
                        } == Verified
                });
        }
        if RecorderAction::tool(name) {
            return self.recorder;
        }
        if crate::factory_kit::is_edit(name) {
            return self.factory_kit_requests;
        }
        if let Some(format) = crate::MosaicImportFormat::tool(name) {
            return self.mosaic_imports.contains_key(&format);
        }
        if name == "create_multisample" || crate::sample_load::load_tool(name) {
            return !self.sample_loads.is_empty() || self.sample_folders.is_some();
        }
        if crate::project_history::is_history_tool(name) {
            return self
                .project_history
                .as_ref()
                .is_some_and(|view| view.enabled(name));
        }
        match name {
            "run_device_action" => self.device_actions_generation.is_some(),
            "get_sampler_info" | "get_grain_info" => self.sample_info,
            "export_master" | "export_stems" => self.export,
            "set_look" | "apply_theme" => self.appearance_changes,
            "list_themes" => self.appearance_view.is_some(),
            "get_theme" => self.appearance_view.is_some() && self.theme_templates.is_some(),
            "try_on_theme" | "revert_try_on" => self.appearance_changes,
            "save_theme" => self.theme_save,
            "audition_rhythm_voice" => self.rhythm_audition_generation.is_some(),
            "preview_theme" => self.theme_render,
            "preview_file" | "stop_preview" => self.file_preview.is_some(),
            "list_system_fonts" => self.system_fonts.is_some(),
            "save_preset" => self.preset_save,
            "draft_user_tool" | "draft_tool_patch" | "draft_custom_device" => self.script_drafts,
            "list_mosaic_presets" | "load_mosaic_preset" => self.mosaic_presets.is_some(),
            "scan_sample_packs" => self
                .mosaic_presets
                .as_ref()
                .is_some_and(|view| view.allow_scan),
            "list_user_presets" | "apply_user_preset" => self.user_presets.is_some(),
            "install_downloads" => self.download_install && self.catalog.is_some(),
            "remove_downloads" => self.download_remove && self.catalog.is_some(),
            "list_downloads" => self.catalog.is_some(),
            _ => self
                .plugins
                .as_ref()
                .is_some_and(|plugins| plugins.enabled(name)),
        }
    }

    pub(crate) fn update(&mut self, update: impl FnOnce(&mut Self) -> bool) {
        if update(self) {
            self.version = self
                .version
                .checked_add(1)
                .expect("MCP publication version exhausted");
        }
    }
}

/// What the owner has done with a request so far, for the client that waits on it.
#[derive(Default)]
pub(crate) struct Progress {
    /// The revision that the owner started the call from.
    accepted: OnceLock<Option<Stamp>>,
    reviewing: AtomicBool,
    landing: AtomicBool,
}

impl Progress {
    pub(crate) fn accept(&self, stamp: Option<Stamp>) {
        let _ = self.accepted.set(stamp);
    }

    /// Whether the call still applies to the owner's project, once the owner has started it.
    pub(crate) fn current(&self, owner: Option<Stamp>) -> bool {
        self.accepted
            .get()
            .is_none_or(|accepted| self.applies(*accepted, owner))
    }

    pub(crate) fn reviewing(&self) -> bool {
        self.reviewing.load(Ordering::Acquire)
    }

    /// Whether a request made at `expected` still applies to the owner's project.
    pub(crate) fn applies(&self, expected: Option<Stamp>, owner: Option<Stamp>) -> bool {
        expected == owner
            || self.landing.load(Ordering::Acquire)
                && expected
                    .zip(owner)
                    .is_some_and(|(expected, owner)| expected.generation == owner.generation)
    }
}

pub struct HostRequest {
    pub(crate) analysis: crate::server::AnalysisStart,
    pub(crate) rpc_id: Value,
    pub(crate) tool: &'static str,
    pub(crate) action: HostAction,
    pub(crate) stamp: Stamp,
    pub(crate) version: u64,
    pub(crate) publications: Arc<Mutex<LocalCatalogs>>,
    pub(crate) owner_stamp: Arc<Mutex<Option<Stamp>>>,
    pub(crate) progress: Arc<Progress>,
    pub(crate) reply: oneshot::Sender<Value>,
}

impl HostRequest {
    /// Give the owner the full approval time, even for a tool that normally answers at once.
    pub fn begin_review(&self) {
        self.progress.reviewing.store(true, Ordering::Release);
    }

    /// The approved work now moves the project itself, one revision or several. Until
    /// `finish_at`, only another project or a withdrawn grant cancels the request.
    pub fn begin_landing(&self) {
        self.progress.landing.store(true, Ordering::Release);
    }

    pub fn action(&self) -> &HostAction {
        &self.action
    }

    pub fn expected_stamp(&self) -> Stamp {
        self.stamp
    }

    /// Check before queuing playback, opening an approval prompt and finalizing approved work.
    pub fn is_cancelled(&self) -> bool {
        let published = self.publications.lock().expect("MCP catalog lock");
        let owner_stamp = *self.owner_stamp.lock().expect("MCP stamp lock");
        !self.active(&published.host, owner_stamp)
    }

    pub(crate) fn active(&self, published: &HostPublications, owner_stamp: Option<Stamp>) -> bool {
        !self.reply.is_closed()
            && published.version == self.version
            && published.enabled(self.tool)
            && self.progress.applies(Some(self.stamp), owner_stamp)
    }

    /// Answer approved work that may have moved the project to a newer revision.
    pub fn finish_at(self, outcome: Result<HostOutcome, HostRequestError>, stamp: Stamp) {
        // The waiting client gives up when the revision moves, so reply before releasing it.
        let published = self.publications.lock().expect("MCP catalog lock");
        let mut owner_stamp = self.owner_stamp.lock().expect("MCP stamp lock");
        let result = if stamp.generation == self.stamp.generation
            && self.active(&published.host, *owner_stamp)
        {
            *owner_stamp = Some(stamp);
            outcome
                .map_err(|error| error.message().to_owned())
                .and_then(|outcome| encode_outcome(&self.action, outcome))
        } else {
            Err(HostRequestError::Disconnected.message().into())
        };
        let _ = self
            .reply
            .send(protocol::tool_response(self.rpc_id, result, Some(stamp)));
    }

    pub fn finish(self, outcome: Result<HostOutcome, HostRequestError>, stamp: Stamp) {
        let result = if stamp != self.stamp || self.is_cancelled() {
            Err(HostRequestError::Disconnected.message().into())
        } else {
            outcome
                .map_err(|error| error.message().to_owned())
                .and_then(|outcome| encode_outcome(&self.action, outcome))
        };
        let _ = self
            .reply
            .send(protocol::tool_response(self.rpc_id, result, Some(stamp)));
    }
}

fn opaque_token(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 96
        && !value.starts_with('.')
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'+'))
}

fn display_name(value: &str, max: usize) -> bool {
    !value.trim().is_empty()
        && value.len() <= max
        && !value.starts_with('.')
        && !value.contains(|ch: char| ch.is_control() || matches!(ch, '/' | '\\' | ':'))
}

pub(crate) fn parse(
    name: &str,
    args: &Value,
    toolsets: &crate::Toolsets,
    published: &HostPublications,
) -> Result<HostAction, String> {
    if name == "run_device_action" {
        return crate::DeviceActionRequest::parse(args).map(HostAction::DeviceAction);
    }
    if let Some(kind) = SessionActionKind::from_tool(name) {
        return session_action(
            kind,
            args,
            published
                .session
                .contains(&SessionActionKind::LaunchSlotVelocity),
        )
        .map(HostAction::Session);
    }
    if let Some(kind) = crate::AnalysisKind::tool(name) {
        return crate::AnalysisAction::parse(kind, args).map(HostAction::Analysis);
    }
    if RecorderAction::tool(name) {
        return RecorderAction::parse(name, args).map(HostAction::Recorder);
    }
    if matches!(name, "export_master" | "export_stems") {
        return export_action(name, args).map(HostAction::Export);
    }
    if matches!(name, "set_look" | "apply_theme") {
        return crate::AppearanceAction::parse(name, args, published.user_theme_view.as_ref())
            .map(HostAction::Appearance);
    }
    if matches!(
        name,
        "draft_user_tool" | "draft_tool_patch" | "draft_custom_device"
    ) {
        return crate::ScriptDraft::parse(name, args).map(HostAction::ScriptDraft);
    }
    if matches!(name, "open_plugin_editor" | "close_plugin_editor") {
        return crate::PluginEditorAction::parse(name, args).map(HostAction::PluginEditor);
    }
    if matches!(name, "preview_file" | "stop_preview") {
        return crate::FilePreviewAction::parse(name, args, published).map(HostAction::FilePreview);
    }
    if name == "save_preset" {
        return crate::PresetSave::parse(args).map(HostAction::SavePreset);
    }
    if name == "audition_rhythm_voice" {
        return crate::RhythmAudition::parse(args).map(HostAction::RhythmAudition);
    }
    if name == "create_multisample" {
        return crate::multisample::parse(
            args,
            |folder| published.multisample_references(folder),
            published
                .mosaic_presets
                .as_ref()
                .is_some_and(|publication| publication.allow_scan),
        )
        .map(HostAction::Multisample);
    }
    if let Some(format) = crate::MosaicImportFormat::tool(name) {
        let (_, grant) = published
            .mosaic_imports
            .get(&format)
            .ok_or("Mosaic import is not approved")?;
        return crate::mosaic_import::parse(args, grant).map(HostAction::MosaicImport);
    }
    if crate::factory_kit::is_edit(name) {
        return crate::factory_kit::parse(name, args).map(HostAction::FactoryKit);
    }
    if crate::sample_load::load_tool(name) {
        return crate::sample_load::parse(name, args, |path| published.loadable_sample(path))
            .map(HostAction::SampleLoad);
    }
    if crate::project_history::is_history_tool(name) {
        return published
            .project_history
            .as_ref()
            .ok_or("Project history is not shared")?
            .parse(name, args)
            .map(HostAction::ProjectHistory);
    }
    if crate::ControllerAction::is_tool(name) {
        return crate::ControllerAction::parse(name, args).map(HostAction::Controller);
    }
    let source = DownloadSource::parse(args)?;
    if !toolsets.includes(source.group()) {
        return Err("The download source is disabled by the selected toolsets".into());
    }
    let catalog = published
        .catalog
        .as_ref()
        .ok_or("No approved download catalog")?;
    let ids: Vec<String> =
        serde_json::from_value(args["ids"].clone()).map_err(|_| "Download ids must be strings")?;
    let operation = if name == "install_downloads" {
        DownloadOperation::Install {
            update: args["update"] == true,
        }
    } else {
        DownloadOperation::Remove
    };
    let mut keys = BTreeSet::new();
    if ids.is_empty()
        || ids.len() > MAX_DOWNLOAD_BATCH
        || !ids.iter().all(|id| {
            opaque_token(id)
                && keys.insert(id)
                && catalog.entries.iter().any(|entry| {
                    entry.source == source
                        && entry.id == *id
                        && match operation {
                            DownloadOperation::Install { .. } => entry.available,
                            DownloadOperation::Remove => entry.installed_version.is_some(),
                        }
                })
        })
    {
        return Err("Choose distinct applicable ids from the approved download catalog".into());
    }
    Ok(HostAction::Downloads(DownloadRequest {
        source,
        ids,
        operation,
    }))
}

fn session_action(
    kind: SessionActionKind,
    args: &Value,
    velocity_allowed: bool,
) -> Result<SessionAction, String> {
    let scene = || crate::tools::index(args, "scene");
    let track = || crate::tools::track_id(args);
    Ok(match kind {
        SessionActionKind::LaunchScene => SessionAction::LaunchScene { scene: scene()? },
        SessionActionKind::LaunchSlot => {
            let velocity = args["velocity"].as_f64().unwrap_or(1.);
            if !velocity_allowed && velocity != 1. {
                return Err(
                    "The active Session engine accepts the default launch velocity only".into(),
                );
            }
            SessionAction::LaunchSlot {
                track: track()?,
                scene: scene()?,
                velocity: velocity.clamp(0., 1.) as f32,
            }
        }
        SessionActionKind::ReleaseSlot => SessionAction::ReleaseSlot {
            track: track()?,
            scene: scene()?,
        },
        SessionActionKind::StopSlot => SessionAction::StopSlot { track: track()? },
        SessionActionKind::StopScene => SessionAction::StopScene { scene: scene()? },
        SessionActionKind::StopAll => SessionAction::StopAll,
        SessionActionKind::LaunchSlotVelocity => {
            return Err("Launch velocity is a Session capability, not an operation".into());
        }
        SessionActionKind::CancelScene => SessionAction::CancelScene { scene: scene()? },
        SessionActionKind::CancelSlot => SessionAction::CancelSlot {
            track: track()?,
            scene: scene()?,
        },
        SessionActionKind::BackToArrangement => SessionAction::BackToArrangement {
            track: (!args["trackId"].is_null()).then(track).transpose()?,
        },
    })
}

fn export_name(name: &str) -> bool {
    if !display_name(name, 128)
        || name.trim() != name
        || name.ends_with('.')
        || name.contains(['<', '>', '"', '|', '?', '*'])
        || name.contains(|ch| matches!(ch, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
    {
        return false;
    }
    // Device names are special even with an audio extension on Windows.
    let stem = name
        .split('.')
        .next()
        .unwrap()
        .trim_end()
        .to_ascii_uppercase();
    !matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) && !matches!(
        stem.strip_prefix("COM")
            .or_else(|| stem.strip_prefix("LPT")),
        Some("1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³")
    )
}

fn export_action(name: &str, args: &Value) -> Result<ExportRequest, String> {
    let (kind, display_field) = if name == "export_master" {
        (ExportKind::Master, "path")
    } else {
        (ExportKind::Stems, "folder")
    };
    let suggested_name = args[display_field].as_str().filter(|name| export_name(name))
        .ok_or("Suggest one file or folder name without a path. The project owner selects the destination.")?;
    let text = |field: &str| {
        args[field]
            .as_str()
            .unwrap_or_default()
            .to_ascii_lowercase()
    };
    // An unknown name or number falls back as in the original (ExportTools.cs:23-57). The owner
    // reviews the outcome before anything is written.
    let format = match text("format").as_str() {
        "flac" => ExportFormat::Flac,
        "mp3" => ExportFormat::Mp3,
        _ => ExportFormat::Wav,
    };
    let depth = match text("bitDepth").as_str() {
        "pcm16" | "16" => ExportDepth::Pcm16,
        "pcm24" | "24" => ExportDepth::Pcm24,
        _ if format == ExportFormat::Flac => ExportDepth::Pcm24,
        _ => ExportDepth::Float32,
    };
    let start_beat = args["startBeat"].as_f64().unwrap_or(0.).max(0.);
    let total_beats = args["totalBeats"].as_f64().unwrap_or(0.).max(0.25);
    let bitrate_kbps = match args["bitrateKbps"].as_u64() {
        Some(rate @ (128 | 192 | 256)) => rate as u16,
        _ => 320,
    };
    Ok(ExportRequest {
        kind,
        suggested_name: suggested_name.into(),
        start_beat,
        total_beats,
        format,
        depth,
        bitrate_kbps,
    })
}

fn encode_outcome(action: &HostAction, outcome: HostOutcome) -> Result<Value, String> {
    match (action, outcome) {
        (
            HostAction::MosaicPack(crate::MosaicPackAction::Load { chain: Some(_), .. }),
            HostOutcome::MosaicChainMissing,
        ) => Ok(json!(-1)),
        (
            HostAction::ScriptDraft(crate::ScriptDraft::JavaScript { id, .. }),
            HostOutcome::UserToolDrafted(receipt),
        )
        | (
            HostAction::ScriptDraft(crate::ScriptDraft::ToolPatch { id, .. }),
            HostOutcome::ToolPatchDrafted(receipt),
        ) if crate::script_tools::item_id(&receipt)
            && id.as_ref().is_none_or(|id| *id == receipt) =>
        {
            Ok(json!(receipt))
        }
        (
            HostAction::ScriptDraft(crate::ScriptDraft::Device { .. }),
            HostOutcome::DeviceDrafted,
        ) => Ok(json!(
            "Draft saved: the user reviews and applies it in the device's editor."
        )),
        (HostAction::ScriptDraft(_), HostOutcome::ScriptDraftRejected(message))
            if message.len() <= 512 =>
        {
            Err(message)
        }
        (
            HostAction::Session(
                SessionAction::CancelScene { .. } | SessionAction::CancelSlot { .. },
            ),
            HostOutcome::SessionCancelled(cancelled),
        ) => Ok(json!(cancelled)),
        (
            HostAction::Session(
                SessionAction::CancelScene { .. } | SessionAction::CancelSlot { .. },
            ),
            HostOutcome::SessionDone,
        ) => Err("The owner did not return a cancellation receipt".into()),
        (
            HostAction::Recorder(RecorderAction::RecordScene { .. }),
            HostOutcome::RecorderTrack(track),
        ) => Ok(track.map_or_else(|| json!(0), |track| json!(track))),
        (
            HostAction::Recorder(
                RecorderAction::RecordSlot { .. }
                | RecorderAction::StopSlot { .. }
                | RecorderAction::Stop
                | RecorderAction::StopTransport
                | RecorderAction::SetLoopRecordMode { .. },
            ),
            HostOutcome::RecorderDone,
        ) => Ok(Value::Null),
        (HostAction::Recorder(RecorderAction::RetryTake), HostOutcome::TakeRetried(result)) => {
            Ok(json!({ "result": result }))
        }
        (HostAction::Session(_), HostOutcome::SessionDone)
        | (HostAction::PluginEditor(_), HostOutcome::PluginEditorDone) => Ok(Value::Null),
        (
            HostAction::Export(ExportRequest {
                kind: ExportKind::Master,
                ..
            }),
            HostOutcome::ExportedMaster { receipt },
        ) if opaque_token(&receipt) => Ok(json!(receipt)),
        (
            HostAction::Export(ExportRequest {
                kind: ExportKind::Stems,
                ..
            }),
            HostOutcome::ExportedStems { count },
        ) => Ok(json!(count)),
        (HostAction::Downloads(request), HostOutcome::Downloads(results))
            if results.len() == request.ids.len()
                && request
                    .ids
                    .iter()
                    .all(|id| results.iter().filter(|result| &result.id == id).count() == 1)
                && results.iter().all(|result| {
                    !matches!(
                        (request.operation, result.status),
                        (DownloadOperation::Install { .. }, DownloadStatus::Removed)
                            | (
                                DownloadOperation::Remove,
                                DownloadStatus::Installed | DownloadStatus::Updated
                            )
                    )
                }) =>
        {
            Ok(json!(results))
        }
        (HostAction::Controller(_), HostOutcome::Controller(value)) => Ok(value),
        _ => Err("The project owner returned an invalid operation receipt".into()),
    }
}
