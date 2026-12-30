// SPDX-License-Identifier: AGPL-3.0-only

mod audition;
pub(crate) mod device_drop;
#[cfg(test)]
mod device_tests;
mod devices;
mod factory_presets;
mod fold;
mod folders;
pub(crate) use fold::FOLDED_WIDTH;
#[cfg(test)]
mod import_graph_tests;
mod import_progress;
#[cfg(test)]
mod import_progress_tests;
pub(crate) mod kit_samples;
mod library;
mod modular;
pub(crate) mod mosaic;
pub(crate) mod mosaic_packs;
mod navigation;
mod presets;
mod projects;
#[cfg(test)]
mod rail_tests;
#[cfg(test)]
mod result_tests;
mod results;
mod sample_index;
pub(crate) use sample_index::SharedFile;
mod sample_player;
mod spectrum;
pub(crate) mod system_trash;
mod tags;
#[path = "theme/offscreen/browser.rs"]
mod theme_preview;
mod track;
mod user_dirs;

pub(crate) use audition::DEFAULT_RHYTHM_KIT;
pub(crate) use modular::Insert as ModularInsert;
pub(crate) use projects::{ProjectAction, ProjectTarget};
pub(crate) use track::{
    Controls as TrackInspectorControls, record_input_menu, record_input_picker,
};

use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use eframe::egui::{self, AtomExt, Context, Sense, Stroke, Ui, vec2};
#[cfg(test)]
use eframe::egui::{Rect, pos2};
use import_progress::ImportPreview;
use ndms_session::{
    AudioImportTarget, ClipId, Command, DeviceKind, PreparedSampleTarget, ProjectSession,
    StagedAudio, Stamp, TrackId,
};

use crate::midi_drop::{BrowserMidi, is_midi};
use crate::playback::{GraphReadiness, Playback};
use crate::settings::Translation;
use crate::theme;
use audition::Audition;
pub(crate) use library::supported;
use library::{Entry, Preferences, Scan, normalize, scan};
use navigation::{Files, KeyAction, Mode, Row};
pub(crate) use presets::PaletteDevice;
use presets::PresetState;

pub(crate) const AUDIO_EXTENSIONS: &[&str] = &["wav", "wave", "aif", "aiff", "flac", "mp3"];

pub(crate) struct BrowserAudio(pub PathBuf);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ClipSample {
    pub(crate) stamp: Stamp,
    pub(crate) clip: ClipId,
}

#[derive(Clone)]
pub(crate) struct ClipSampleDrop {
    pub(crate) source: ClipSample,
    pub(crate) target: PreparedSampleTarget,
}

impl ClipSample {
    pub(crate) fn take(ui: &Ui, rect: egui::Rect) -> Option<Self> {
        if !ui.is_enabled()
            || !ui.rect_contains_pointer(rect)
            || !ui.input(|input| input.pointer.button_released(egui::PointerButton::Primary))
        {
            return None;
        }
        let source = *egui::DragAndDrop::payload::<Self>(ui.ctx())?;
        egui::DragAndDrop::clear_payload(ui.ctx());
        Some(source)
    }

    pub(crate) fn drop_on(ui: &Ui, rect: egui::Rect, target: PreparedSampleTarget) {
        let project_only = matches!(target, PreparedSampleTarget::RackSamplerPopup { .. });
        if let Some(source) = Self::take(ui, rect) {
            ClipSampleDrop { source, target }.enqueue(ui.ctx());
        } else if !project_only && let Some(source) = kit_samples::Drag::take(ui, rect) {
            kit_samples::Drop { source, target }.enqueue(ui.ctx());
        } else if ui.is_enabled()
            && ui.rect_contains_pointer(rect)
            && (egui::DragAndDrop::has_payload_of_type::<Self>(ui.ctx())
                || !project_only
                    && egui::DragAndDrop::has_payload_of_type::<kit_samples::Drag>(ui.ctx()))
        {
            ui.painter().rect_stroke(
                rect,
                2.,
                Stroke::new(1.5, theme::color(theme::AMBER)),
                egui::StrokeKind::Inside,
            );
        }
    }
}

impl ClipSampleDrop {
    fn key() -> egui::Id {
        egui::Id::new("ndms-arrangement-clip-sample-drop")
    }

    pub(crate) fn enqueue(self, ctx: &Context) {
        ctx.data_mut(|data| data.insert_temp(Self::key(), Some(self)));
        ctx.request_repaint();
    }

    pub(crate) fn take(ctx: &Context) -> Option<Self> {
        ctx.data_mut(|data| data.remove_temp::<Option<Self>>(Self::key()).flatten())
    }
}

pub(crate) enum ImportedClip {
    Arrangement(TrackId, usize, ClipId),
    Session(TrackId, usize, ClipId),
}

pub(crate) enum AudioDrop {
    Clip(ClipSample),
    Factory(kit_samples::Drag),
    Library(PathBuf),
    File(PathBuf),
    Files(Vec<PathBuf>),
}

pub(crate) fn take_audio_drop(ui: &Ui, rect: egui::Rect) -> Option<(AudioDrop, egui::Pos2)> {
    take_audio_drop_at(ui, rect, None)
}

/// Like [`take_audio_drop`], but a clip dragged out of the song counts as a sample as well.
pub(crate) fn take_sample_drop(ui: &Ui, rect: egui::Rect) -> Option<AudioDrop> {
    ClipSample::take(ui, rect)
        .map(AudioDrop::Clip)
        .or_else(|| take_audio_drop(ui, rect).map(|(drop, _)| drop))
}

/// A Session slot takes the first of the dropped files (SessionView.Grid.cs:444).
pub(crate) fn take_slot_audio_drop(ui: &Ui, slot: egui::Rect) -> Option<AudioDrop> {
    if let Some(sample) = ClipSample::take(ui, slot) {
        return Some(AudioDrop::Clip(sample));
    }
    Some(match take_audio_drop_at(ui, slot, Some(slot))?.0 {
        AudioDrop::Files(files) => AudioDrop::File(files.into_iter().next()?),
        drop => drop,
    })
}

pub(crate) fn take_arrangement_audio_drop(
    ui: &Ui,
    lane: egui::Rect,
    row: egui::Rect,
) -> Option<(AudioDrop, egui::Pos2)> {
    take_audio_drop_at(ui, lane, Some(row))
}

fn take_audio_drop_at(
    ui: &Ui,
    rect: egui::Rect,
    row: Option<egui::Rect>,
) -> Option<(AudioDrop, egui::Pos2)> {
    if !ui.is_enabled() {
        return None;
    }
    if ui.rect_contains_pointer(rect)
        && ui.input(|input| input.pointer.button_released(egui::PointerButton::Primary))
        && let Some(point) = ui.input(|input| input.pointer.latest_pos())
    {
        let drop = egui::DragAndDrop::payload::<kit_samples::Drag>(ui.ctx())
            .map(|source| AudioDrop::Factory(*source))
            .or_else(|| {
                egui::DragAndDrop::payload::<BrowserAudio>(ui.ctx())
                    .map(|path| AudioDrop::Library(path.0.clone()))
            });
        if let Some(drop) = drop {
            egui::DragAndDrop::clear_payload(ui.ctx());
            return Some((drop, point));
        }
    }
    let is_audio = |file: &egui::DroppedFile| file.path.as_deref().is_some_and(supported);
    if !ui.input(|input| {
        let files = &input.raw.dropped_files;
        (row.is_some() || files.len() == 1) && files.iter().any(is_audio)
    }) {
        return None;
    }
    let mut point = crate::midi_drop::external_drop_position(ui)?;
    if !ui
        .clip_rect()
        .intersect(row.unwrap_or(rect))
        .contains(point)
        || ui.ctx().layer_id_at(point) != Some(ui.layer_id())
    {
        return None;
    }
    // Dropping on either header starts at the visible left edge.
    if !rect.contains(point) {
        point.x = rect.left();
    }
    let mut paths: Vec<_> = ui.input_mut(|input| {
        input
            .raw
            .dropped_files
            .extract_if(.., |file| is_audio(file))
            .filter_map(|file| file.path)
            .collect()
    });
    let drop = if paths.len() == 1 {
        AudioDrop::File(paths.pop()?)
    } else {
        AudioDrop::Files(paths)
    };
    Some((drop, point))
}

pub(crate) struct BrowserTarget<'a> {
    pub(crate) session: &'a ProjectSession,
    pub(crate) selected_track: Option<TrackId>,
    pub(crate) plugins: &'a [ndms_plugins::PluginDescriptor],
    pub(crate) plugin_visibility: &'a crate::settings::plugin_visibility::Visibility,
    pub(crate) master_selected: bool,
    pub(crate) blocked: bool,
}

#[derive(Clone, Copy)]
struct Destination {
    stamp: Stamp,
    target: AudioImportTarget,
}

enum Intent {
    Insert(Destination),
    Audition,
}

enum Request {
    ChooseFile {
        new_track: bool,
    },
    Relink,
    ChooseFolder,
    ChooseProjectsFolder,
    UseDefaultSamplesFolder,
    UseDefaultProjectsFolder,
    Refresh,
    StopAudition,
    DeviceAudition(u64, audition::Plan, f64),
    SavedDevice(devices::SavedAction),
    ImportPreset,
    Folder(folders::Action),
    RevealFile(PathBuf),
    DropFiles(Vec<PathBuf>, Destination),
    Prepare {
        source: PathBuf,
        from_library: bool,
        intent: Intent,
    },
}

struct Pending {
    job: std::thread::JoinHandle<Result<(StagedAudio, ndms_import::SampleFacts), String>>,
    source: PathBuf,
    original_source: Option<PathBuf>,
    destination: Destination,
    progress: Arc<Mutex<ImportPreview>>,
    /// Files dropped with or after this one, in the order they land.
    remaining: VecDeque<(PathBuf, Destination)>,
}

impl Pending {
    /// Edits do not stop an import. Another song, or the loss of its track, does
    /// (ImportSession.cs:60).
    fn can_land(&self, session: &ProjectSession) -> bool {
        self.destination.stamp.generation == session.stamp().generation
            && target_exists(session, self.destination.target)
    }

    fn name(&self) -> std::borrow::Cow<'_, str> {
        self.source
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
    }
}

pub(crate) struct PendingAudioTrack<'a> {
    pub track: Option<TrackId>,
    pub name: std::borrow::Cow<'a, str>,
    pub beat: f64,
    pub preview: ImportPreview,
}

impl<'a> PendingAudioTrack<'a> {
    /// `None` for a Session slot, which the arrangement does not show.
    fn new(source: &'a Path, target: AudioImportTarget, preview: ImportPreview) -> Option<Self> {
        let (track, beat) = match target {
            AudioImportTarget::NewArrangementTrack { beat } => (None, beat),
            AudioImportTarget::Arrangement { track, beat } => (Some(track), beat),
            AudioImportTarget::Session { .. } => return None,
        };
        Some(Self {
            track,
            name: source.file_name()?.to_string_lossy(),
            beat,
            preview,
        })
    }
}

struct ImportGraphNotice {
    stamp: Stamp,
    readiness: GraphReadiness,
    message: Result<String, String>,
}

struct CommittedAudioImport {
    generation: u64,
    clip: ClipId,
    created_track: Option<TrackId>,
    name: String,
}

impl CommittedAudioImport {
    fn is_current(&self, session: &ProjectSession) -> bool {
        self.generation == session.stamp().generation
            && session.active_audio_clip_address(self.clip).is_some()
    }
}

#[derive(Default)]
pub(crate) struct ArrangementAudioImports<'a> {
    pub(crate) placeholder: Option<PendingAudioTrack<'a>>,
    pub(crate) queued: Vec<PendingAudioTrack<'a>>,
    pub(crate) processing_tracks: Vec<TrackId>,
}

type ScanResult = Result<Scan, String>;
type RelinkJob =
    std::thread::JoinHandle<Result<(ndms_session::EditPreview, usize), ndms_session::SessionError>>;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Tab {
    #[default]
    Files,
    Presets,
    Projects,
    Settings,
    Instruments,
    AudioEffects,
    MidiEffects,
    TrackInspector,
    Modular,
    Map,
    History,
}

#[derive(Default)]
pub(crate) struct Controls<'a> {
    pub(crate) inspector: Option<TrackInspectorControls<'a>>,
    pub(crate) monitor: Option<&'a mut crate::midi_monitor::Monitor>,
    pub(crate) history: crate::workspace_ui::history::DockControls,
}

#[derive(Clone)]
pub(crate) struct OriginPaths {
    recent: Vec<PathBuf>,
    older_sources: Arc<BTreeSet<String>>,
    roots: Vec<PathBuf>,
    state: Option<PathBuf>,
}

impl OriginPaths {
    pub(crate) fn resolve(&self, reference: &str) -> Option<PathBuf> {
        let path = Path::new(reference);
        if !path.is_absolute()
            || !supported(path)
            || path
                .components()
                .any(|part| part == std::path::Component::ParentDir)
            || !(self
                .recent
                .iter()
                .any(|file| file.as_os_str() == path.as_os_str())
                || self.older_sources.contains(reference)
                || self
                    .roots
                    .iter()
                    .any(|root| root.is_absolute() && path.starts_with(root)))
        {
            return None;
        }
        let canonical = path.canonicalize().ok()?;
        (canonical.as_os_str() == path.as_os_str()
            && canonical.is_file()
            && is_original_source(&canonical, None, self.state.as_deref()))
        .then_some(canonical)
    }

    fn key() -> egui::Id {
        egui::Id::new("clip-locate-sources")
    }

    pub(crate) fn menu_source(ctx: &Context, reference: &str) -> Option<PathBuf> {
        let paths = ctx.data(|data| data.get_temp::<Self>(Self::key()))?;
        paths.resolve(reference)
    }
}

#[derive(Default)]
pub(crate) struct BrowserState {
    pub(crate) side: crate::workspace_ui::dock::BrowserSide,
    tab: Tab,
    other_tab: Option<Tab>,
    in_modular: bool,
    tool_bounds: Option<egui::Rect>,
    folded: bool,
    pub(crate) modular: modular::Browser,
    pub(crate) history: crate::workspace_ui::history::Docked,
    audition: Option<Audition>,
    preset_preview: audition::Panel,
    sample_player: sample_player::Player,
    state_root: Option<PathBuf>,
    ephemeral: Option<tempfile::TempDir>,
    preferences: Preferences,
    library_locations: OnceCell<user_dirs::Locations>,
    last_import_folder: Option<PathBuf>,
    folders: folders::Folders,
    system_trash: system_trash::SystemTrash,
    pack_roots: Vec<PathBuf>,
    extra_mosaic_packs: Option<PathBuf>,
    settings_error: Option<String>,
    dirty: bool,
    library: Vec<Entry>,
    mosaic_rows: Vec<usize>,
    index: sample_index::Index,
    scanned_directories: BTreeMap<PathBuf, Vec<PathBuf>>,
    files: Files,
    scans: Vec<(PathBuf, mpsc::Receiver<ScanResult>)>,
    query: String,
    selected: Option<PathBuf>,
    clip_source: Option<PathBuf>,
    pending_clip_location: Option<PathBuf>,
    tag_input: String,
    requests: Vec<Request>,
    midi_open: Option<PathBuf>,
    pending: Option<Pending>,
    imported_clip: Option<ImportedClip>,
    committed_audio_imports: Vec<CommittedAudioImport>,
    import_graph_notice: Option<ImportGraphNotice>,
    relink: Option<RelinkJob>,
    notice: Option<Result<String, String>>,
    presets: PresetState,
    factory_kits: crate::devices_editor::factory_kits::Jobs,
    devices: devices::State,
    pub(crate) saved_devices: crate::custom_devices::library::Library,
    track_inspector: track::State,
    projects: projects::Projects,
}

pub(crate) use devices::device_key;

pub(crate) fn palette_builtins(
    stage: ndms_session::DeviceKind,
) -> impl Iterator<Item = (i32, String, &'static str, &'static str)> {
    devices::palette_builtins(stage)
}

impl BrowserState {
    fn library_locations(&self) -> &user_dirs::Locations {
        self.library_locations
            .get_or_init(user_dirs::Locations::system)
    }

    pub(crate) fn project_picker_directory(&self) -> Option<&Path> {
        self.projects_location()
            .and_then(user_dirs::picker_directory)
    }

    fn sample_picker_directory(&self) -> Option<&Path> {
        self.samples_location()
            .and_then(user_dirs::picker_directory)
    }

    fn audio_import_directory(&self) -> Option<&Path> {
        self.last_import_folder
            .as_deref()
            .filter(|path| path.is_dir())
            .or_else(|| self.sample_picker_directory())
    }

    pub(crate) fn synthetic_preview() -> Self {
        Self {
            library: [
                ("Air.wav", "Foley · mono"),
                ("Glass.wav", "Texture · stereo"),
                ("Kick.wav", "Drums · mono"),
                ("Shaker.wav", "Percussion · stereo"),
            ]
            .into_iter()
            .map(|(name, detail)| Entry::new(name.into(), detail.into()))
            .collect(),
            ..Self::default()
        }
    }

    /// A new window opens on Instruments (BrowserView.cs 382).
    pub(crate) fn open_first_tab(&mut self) {
        self.select_tab(Tab::Instruments);
    }

    pub(crate) fn configure(&mut self, state_root: Option<PathBuf>) {
        if let Err(error) = self.saved_devices.configure(state_root.as_deref()) {
            self.notice = Some(Err(error));
        }
        self.presets.reset();
        self.presets.clear_storage_selection();
        self.settings_error = None;
        self.state_root = state_root.map(|root| root.join("browser"));
        if let Some(path) = self.settings_path() {
            match Preferences::load(&path) {
                Ok(settings) => {
                    self.folded = settings.folded;
                    self.preferences = settings;
                    self.rebuild_files();
                    if self.preferences.browse_mode {
                        let folder = self
                            .preferences
                            .browse_folder
                            .as_ref()
                            .filter(|folder| {
                                self.in_approved_folder(folder)
                                    && folder.is_dir()
                                    && folder.canonicalize().is_ok_and(|p| &p == *folder)
                            })
                            .or_else(|| self.default_folder())
                            .cloned();
                        self.files.change_mode(Mode::Browse, folder);
                    }
                    if !self.preferences.roots.is_empty() {
                        self.requests.push(Request::Refresh);
                    }
                }
                Err(error) => self.settings_error = Some(error),
            }
        }
    }

    pub(crate) fn mcp_preset_store_available(&self) -> bool {
        self.settings_error.is_none() && self.state_root.is_some()
    }

    pub(crate) fn palette_presets(
        &self,
    ) -> impl Iterator<Item = (&str, ndms_session::preset::PresetPatch)> {
        self.preferences
            .presets
            .iter()
            .filter(|preset| ndms_session::preset::valid_preset_name(preset.name()))
            .filter_map(|preset| Some((preset.name(), preset.load_patch()?)))
    }

    /// The favorite star and the tags of the devices that have any, by [`device_key`].
    pub(crate) fn palette_marks(&self) -> impl Iterator<Item = (&str, bool, Vec<&str>)> {
        self.preferences.devices.marks()
    }

    #[cfg(test)]
    pub(crate) fn palette_mark_fixture(&mut self, favorite: &str, tagged: &str, title: &str) {
        self.preferences
            .devices
            .mark_fixture(favorite, tagged, title);
    }

    /// Saved racks, Custom devices and plug-ins, which bring their whole device.
    pub(crate) fn palette_devices(&self) -> impl Iterator<Item = PaletteDevice> {
        self.preferences
            .presets
            .iter()
            .filter_map(presets::Preset::palette_device)
    }

    pub(crate) fn mcp_user_presets(&self) -> Vec<ndms_mcp::UserPreset> {
        self.preferences
            .presets
            .iter()
            .filter_map(presets::Preset::mcp_publication)
            .take(ndms_mcp::USER_PRESET_LIMIT)
            .collect()
    }

    pub(crate) fn mcp_save_preset(
        &mut self,
        session: &ProjectSession,
        save: &ndms_mcp::PresetSave,
        plugins: &[ndms_plugins::PluginDescriptor],
    ) -> Result<bool, ndms_mcp::HostRequestError> {
        use ndms_mcp::HostRequestError;
        let path = self
            .settings_path()
            .filter(|_| self.mcp_preset_store_available())
            .ok_or(HostRequestError::Unavailable)?;
        let name = library::normalize(&save.display_name);
        if self
            .preferences
            .presets
            .iter()
            .any(|preset| library::normalize(preset.name()) == name)
        {
            return Err(HostRequestError::Denied);
        }
        let Some(preset) = presets::Preset::mcp_capture(session, save, plugins) else {
            return Ok(false);
        };
        let used = self
            .preferences
            .presets
            .iter()
            .chain(&self.preferences.preset_trash)
            .filter_map(presets::Preset::mcp_complete)
            .take(ndms_mcp::USER_PRESET_LIMIT)
            .count();
        if used == ndms_mcp::USER_PRESET_LIMIT {
            return Err(HostRequestError::PresetLibraryFull);
        }
        self.preferences.presets.push(preset);
        if self.preferences.save(&path).is_err() {
            self.preferences.presets.pop();
            return Err(HostRequestError::Failed);
        }
        self.dirty = false;
        Ok(true)
    }

    pub(crate) fn request_device_import(&mut self) {
        self.requests
            .push(Request::SavedDevice(devices::SavedAction::Import));
    }

    pub(crate) fn request_preset_import(&mut self) {
        self.requests.push(Request::ImportPreset);
    }

    pub(crate) fn request_import(&mut self) {
        self.requests.push(Request::ChooseFile { new_track: true });
        self.set_folded(false, true);
    }

    pub(crate) fn set_pack_roots(&mut self, ctx: &Context, mut roots: Vec<PathBuf>) {
        roots.sort();
        roots.dedup();
        if self.pack_roots == roots {
            return;
        }
        for root in &roots {
            if !self.pack_roots.contains(root) {
                self.files.expanded.insert(root.clone());
            }
        }
        self.index.prioritize(
            roots
                .iter()
                .filter(|root| !self.pack_roots.contains(root))
                .cloned(),
        );
        self.pack_roots = roots;
        self.prune_folders();
        if !self
            .requests
            .iter()
            .any(|request| matches!(request, Request::Refresh))
        {
            for root in self.pack_roots.clone() {
                self.scan_folder(ctx, root);
            }
        }
    }

    fn roots(&self) -> impl Iterator<Item = &PathBuf> {
        self.preferences.roots.iter().chain(&self.pack_roots)
    }

    pub(crate) fn in_approved_folder(&self, path: &Path) -> bool {
        self.roots().any(|root| path.starts_with(root))
    }

    pub(crate) fn can_read_browser_file(&self, path: &Path) -> bool {
        self.in_approved_folder(path) || self.tab == Tab::Files && self.files.listed_file(path)
    }

    pub(crate) fn origin_paths(&self) -> OriginPaths {
        OriginPaths {
            recent: self.preferences.recent.clone(),
            older_sources: self.preferences.older_sources.clone(),
            roots: self.roots().cloned().collect(),
            state: self.state_root.clone(),
        }
    }

    // Menus may use a snapshot for display. Dispatch always rechecks current permissions.
    pub(crate) fn prepare_locate_menu(&self, ctx: &Context) {
        let paths = egui::Popup::is_any_open(ctx).then(|| self.origin_paths());
        ctx.data_mut(|data| {
            if let Some(paths) = paths {
                data.insert_temp(OriginPaths::key(), paths);
            } else {
                data.remove::<OriginPaths>(OriginPaths::key());
            }
        });
    }

    /// Lists plug-ins from earlier scans that this project has not reviewed.
    pub(crate) fn list_unreviewed(&mut self, plugins: Vec<ndms_plugins::PluginDescriptor>) {
        self.devices.unreviewed = plugins;
    }

    pub(crate) fn take_plugin_review(&mut self) -> Option<ndms_plugins::PluginId> {
        self.devices.review.take()
    }

    pub(crate) fn mark_clip_source(&mut self, path: Option<PathBuf>) {
        self.clip_source = path;
    }

    pub(crate) fn locate_clip_file(&mut self, path: PathBuf) -> Result<(), String> {
        self.set_folded(false, true);
        self.pending_clip_location = None;
        let in_tree = self.in_approved_folder(&path);
        if in_tree && !self.library.iter().any(|entry| entry.path == path) {
            if self.scans.iter().any(|(root, _)| path.starts_with(root))
                || self
                    .requests
                    .iter()
                    .any(|request| matches!(request, Request::Refresh))
            {
                self.pending_clip_location = Some(path);
                self.select_tab(Tab::Files);
                return Ok(());
            }
            return Err("The source file is not indexed in its Browser folder.".into());
        }
        self.select_tab(Tab::Files);
        self.index.clear_filters();
        self.query.clear();
        self.preferences.favorites_only = false;
        self.files.clear_project_source();
        if in_tree {
            self.files.change_mode(Mode::Tree, None);
            self.files.expand_parents(&path);
        } else {
            // Locate can show this project-granted file without exposing its neighbors.
            self.files.project_source = Some(Entry::new(path.clone(), String::new()));
            self.files.change_mode(Mode::Browse, None);
            self.files.go(path.parent().map(Path::to_owned));
        }
        self.files.cursor = Some(path.clone());
        self.files.scroll_to_cursor = true;
        self.files.scroll_to_top = false;
        self.files.focus_list = true;
        self.stop_audition();
        self.tag_input.clear();
        if supported(&path) && self.in_approved_folder(&path) {
            self.preset_preview.sample = Some(path.clone());
        }
        self.selected = Some(path);
        self.reload_sample(false);
        Ok(())
    }

    pub(crate) fn take_midi_open(&mut self) -> Option<PathBuf> {
        self.midi_open.take()
    }

    fn prune_folders(&mut self) {
        let roots = self.roots().cloned().collect::<Vec<_>>();
        self.index.retain_shared_roots(&roots);
        self.scans.retain(|(path, _)| roots.contains(path));
        self.scanned_directories
            .retain(|path, _| roots.contains(path));
        let approved = |path: &Path| roots.iter().any(|root| path.starts_with(root));
        self.library.retain(|entry| approved(&entry.path));
        self.rebuild_files();
        if self
            .selected
            .as_deref()
            .is_some_and(|path| !approved(path) && kit_samples::Sound::find(path).is_none())
        {
            self.select_sample(None);
        }
    }

    fn rebuild_files(&mut self) {
        self.index.reset(self.roots().cloned().collect());
        self.rebuild_navigation();
    }

    fn rebuild_navigation(&mut self) {
        self.mosaic_rows = self
            .library
            .iter()
            .enumerate()
            .filter_map(|(i, entry)| mosaic::supported(&entry.path).then_some(i))
            .collect();
        let mut roots = self.preferences.roots.clone();
        let mut packs = Vec::new();
        for pack in &self.pack_roots {
            if self
                .preferences
                .roots
                .iter()
                .any(|root| pack.starts_with(root))
            {
                continue;
            }
            roots.push(pack.clone());
            if !self
                .preferences
                .roots
                .iter()
                .any(|root| root.starts_with(pack))
            {
                packs.push(pack.clone());
            }
        }
        let default = self.sample_pack_folder().cloned();
        self.files.rebuild(
            roots,
            self.scanned_directories.values().flatten(),
            &self.library,
            default.as_deref().map(|home| (home, packs.as_slice())),
        );
    }

    pub(crate) fn files_have_focus(&self, ctx: &Context) -> bool {
        self.tab == Tab::Files && ctx.memory(|memory| memory.has_focus(files_focus()))
    }

    pub(crate) fn handle_shortcuts(
        &mut self,
        ctx: &Context,
        preferences: &crate::settings::Preferences,
    ) {
        use crate::settings::Shortcut;
        use egui::{Key, Modifiers};

        if !self.files_have_focus(ctx) {
            return;
        }
        self.files.key = ctx.input_mut(|input| {
            if preferences.consume_browser(input, Shortcut::BrowserEditPath) {
                return Some(KeyAction::EditPath);
            }
            if self.files.mode == Mode::Browse {
                for (shortcut, action) in [
                    (Shortcut::BrowserBack, KeyAction::Back),
                    (Shortcut::BrowserForward, KeyAction::Forward),
                    (Shortcut::BrowserUp, KeyAction::Up),
                ] {
                    if preferences.consume_browser(input, shortcut) {
                        return Some(action);
                    }
                }
            }
            [
                (Key::ArrowUp, KeyAction::PreviousRow),
                (Key::ArrowDown, KeyAction::NextRow),
                (Key::ArrowLeft, KeyAction::Left),
                (Key::ArrowRight, KeyAction::Right),
                (Key::Enter, KeyAction::Enter),
                (Key::Space, KeyAction::Audition),
            ]
            .into_iter()
            .find_map(|(key, action)| {
                let mut pressed = false;
                input.events.retain(|event| {
                    let hit = matches!(event, egui::Event::Key {
                        key: actual, pressed: true, modifiers, ..
                    } if *actual == key && *modifiers == Modifiers::NONE);
                    pressed |= hit;
                    !hit
                });
                pressed.then_some(action)
            })
        });
        if self.files.key.is_some() {
            ctx.memory_mut(|memory| memory.move_focus(egui::FocusDirection::None));
        }
    }

    pub(crate) fn request_drop(
        &mut self,
        drop: AudioDrop,
        stamp: Stamp,
        target: AudioImportTarget,
    ) {
        let (source, from_library) = match drop {
            AudioDrop::Library(path) => (path, true),
            AudioDrop::File(path) => (path, false),
            AudioDrop::Files(paths) => {
                self.requests
                    .push(Request::DropFiles(paths, Destination { stamp, target }));
                return;
            }
            AudioDrop::Clip(_) | AudioDrop::Factory(_) => return,
        };
        self.requests.push(Request::Prepare {
            source,
            from_library,
            intent: Intent::Insert(Destination { stamp, target }),
        });
    }

    pub(crate) fn importing_audio(&self) -> bool {
        self.pending.is_some()
    }

    pub(crate) fn cancel_audio_import(&mut self, ctx: &Context) {
        // Dropping the only UI handle also interrupts the decoder at its next block.
        if let Some(pending) = self.pending.take() {
            self.notice = Some(Ok(
                Translation::shared(ctx).format("Cancelled import of {0}.", &[&pending.name()])
            ));
        }
    }

    pub(crate) fn audio_import_progress(&self) -> Option<f32> {
        self.pending.as_ref()?.progress.lock().ok()?.fraction
    }

    fn pending_audio_track(&self, session: &ProjectSession) -> Option<PendingAudioTrack<'_>> {
        let pending = (self.pending.as_ref()).filter(|pending| pending.can_land(session))?;
        let preview = pending.progress.lock().ok()?.clone();
        PendingAudioTrack::new(&pending.source, pending.destination.target, preview)
    }

    pub(crate) fn arrangement_audio_imports(
        &self,
        session: &ProjectSession,
    ) -> ArrangementAudioImports<'_> {
        let placeholder = self.pending_audio_track(session);
        let queued = (self.pending.iter())
            .filter(|pending| pending.destination.stamp.generation == session.stamp().generation)
            .flat_map(|pending| &pending.remaining)
            .filter(|(_, destination)| target_exists(session, destination.target))
            .filter_map(|(path, destination)| {
                PendingAudioTrack::new(path, destination.target, ImportPreview::default())
            })
            .collect();
        ArrangementAudioImports {
            placeholder,
            queued,
            processing_tracks: self
                .committed_audio_imports
                .iter()
                .filter(|import| import.is_current(session))
                .filter_map(|import| import.created_track)
                .collect(),
        }
    }

    pub(crate) fn processing_audio_import(&self, session: &ProjectSession) -> Option<&str> {
        self.committed_audio_imports
            .iter()
            .rev()
            .find(|import| import.is_current(session))
            .map(|import| import.name.as_str())
    }

    pub(crate) fn poll_import_graph(
        &mut self,
        ctx: &Context,
        session: &ProjectSession,
        playback: &Playback,
    ) {
        if self.import_graph_notice.as_ref().is_some_and(|notice| {
            notice.stamp != session.stamp() || notice.readiness != playback.graph_readiness(session)
        }) {
            self.import_graph_notice = None;
        }
        if self.committed_audio_imports.is_empty() {
            return;
        }
        self.committed_audio_imports
            .retain(|import| import.is_current(session));
        if let Some(import) = self.committed_audio_imports.last() {
            let name = &import.name;
            let readiness = playback.graph_readiness(session);
            let tr = &Translation::shared(ctx);
            let message = match readiness {
                GraphReadiness::Preparing => {
                    ctx.request_repaint_after(Duration::from_millis(25));
                    return;
                }
                GraphReadiness::Ready => Ok(tr.format("Added {0}", &[name])),
                GraphReadiness::Disconnected => {
                    Ok(tr.format("Placed {0}. Playback output is disconnected.", &[name]))
                }
                GraphReadiness::Failed => {
                    Err(tr.format("Placed {0}. Playback graph preparation failed.", &[name]))
                }
            };
            self.import_graph_notice = Some(ImportGraphNotice {
                stamp: session.stamp(),
                readiness,
                message,
            });
            self.committed_audio_imports.clear();
        }
        ctx.request_repaint();
    }

    pub(crate) fn take_imported_clip(&mut self) -> Option<ImportedClip> {
        self.imported_clip.take()
    }

    pub(crate) fn shutdown(&mut self, shutdown: &mut crate::shutdown::Shutdown) {
        if let Some(pending) = self.pending.take() {
            drop(pending.progress);
            shutdown.join("audio import", pending.job, |result| match result {
                Ok(_) => Ok(()),
                Err(error)
                    if error
                        == format!(
                            "Audio import failed: {}",
                            std::io::Error::from(std::io::ErrorKind::Interrupted)
                        ) =>
                {
                    Ok(())
                }
                Err(_) => Err("failed"),
            });
        }
        if let Some(job) = self.relink.take() {
            shutdown.join("sample relink", job, |result| {
                result.map(|_| ()).map_err(|_| "failed")
            });
        }
        self.sample_player.shutdown(shutdown);
        self.cancel_or_reset();
        self.preset_preview.shutdown(shutdown);
    }

    pub(crate) fn cancel_or_reset(&mut self) {
        self.committed_audio_imports.clear();
        self.import_graph_notice = None;
        self.reset_for_saved_copy();
    }

    pub(crate) fn reset_for_saved_copy(&mut self) {
        self.requests.retain(|request| {
            !matches!(
                request,
                Request::ChooseFile { .. }
                    | Request::Relink
                    | Request::ChooseProjectsFolder
                    | Request::UseDefaultProjectsFolder
                    | Request::SavedDevice(_)
                    | Request::ImportPreset
                    | Request::Prepare { .. }
                    | Request::DropFiles(..)
            )
        });
        self.pending = None;
        self.imported_clip = None;
        self.pending_clip_location = None;
        self.clip_source = None;
        let project_source = self.files.project_source.as_ref().map(|entry| &entry.path);
        if project_source.is_some() && self.selected.as_ref() == project_source {
            self.selected = None;
        }
        self.files.clear_project_source();
        self.midi_open = None;
        self.relink = None;
        self.stop_audition();
        self.reload_sample(false);
        self.notice = None;
        self.presets.reset();
        self.preset_preview.reset_selection();
        self.factory_kits = Default::default();
        self.devices.clear_notice();
    }

    pub(crate) fn reveal_manual_tab(&mut self, anchor: &str) -> bool {
        let tab = match anchor {
            "ui:browser.tab.instruments" => Tab::Instruments,
            "ui:browser.tab.audio-effects" => Tab::AudioEffects,
            "ui:browser.tab.midi-effects" => Tab::MidiEffects,
            "ui:browser.tab.files" => Tab::Files,
            "ui:browser.tab.presets" => Tab::Presets,
            "ui:browser.tab.projects" => Tab::Projects,
            "ui:browser.tab.history" => Tab::History,
            "ui:browser.tab.midi-map" => Tab::Map,
            "ui:browser.tab.modular" => {
                self.set_modular_context(true);
                Tab::Modular
            }
            "ui:browser.tab.track" => Tab::TrackInspector,
            _ => return false,
        };
        self.select_tab(tab);
        self.set_folded(false, false);
        true
    }

    /// Show Audio Effects with the keyboard in its search.
    pub(crate) fn find_audio_effect(&mut self) {
        self.select_tab(Tab::AudioEffects);
        self.set_folded(false, true);
        self.devices.focus_search = true;
    }

    /// Show Instruments with the keyboard in its search.
    pub(crate) fn find_instrument(&mut self) {
        self.select_tab(Tab::Instruments);
        self.devices.focus_search = true;
    }

    pub(crate) fn set_modular_context(&mut self, in_modular: bool) {
        if self.in_modular != in_modular {
            self.in_modular = in_modular;
            let default = if in_modular {
                Tab::Modular
            } else {
                Tab::default()
            };
            let tab = self.other_tab.replace(self.tab).unwrap_or(default);
            self.select_tab(tab);
        }
    }

    fn preview_row_focused(&self, ctx: &Context) -> bool {
        self.preset_preview
            .selected
            .is_some_and(|row| ctx.memory(|memory| memory.has_focus(row)))
    }

    pub(crate) fn tool_has_focus(&self, ctx: &Context) -> bool {
        if self.preview_row_focused(ctx) {
            return true;
        }
        self.tool_bounds
            .zip(
                ctx.memory(|memory| memory.focused())
                    .and_then(|id| ctx.read_response(id)),
            )
            .is_some_and(|(bounds, response)| {
                response.enabled()
                    && response.sense.senses_click()
                    && bounds.contains_rect(response.rect)
            })
    }

    fn active_query(&mut self) -> &mut String {
        match self.tab {
            Tab::Instruments | Tab::AudioEffects | Tab::MidiEffects => &mut self.devices.query,
            Tab::Presets => &mut self.presets.query,
            Tab::Projects => &mut self.projects.query,
            _ => &mut self.query,
        }
    }

    fn select_tab(&mut self, tab: Tab) {
        if self.tab != tab {
            self.tool_bounds = None;
            match self.tab {
                Tab::Files => self.stop_sample_player(),
                Tab::Instruments | Tab::AudioEffects | Tab::MidiEffects | Tab::Presets => {
                    self.dismiss_device_audition();
                    self.preset_preview.reset_selection();
                }
                Tab::History => self.history.invalidate(),
                _ => {}
            }
            if tab == Tab::Projects {
                self.projects.refresh();
            }
            let query = std::mem::take(self.active_query());
            self.tab = tab;
            *self.active_query() = query;
        }
    }

    pub(crate) fn stop_sample_player(&mut self) {
        self.sample_player.suspend();
        self.requests.retain(|request| {
            !matches!(
                request,
                Request::Prepare {
                    intent: Intent::Audition,
                    ..
                }
            )
        });
    }

    pub(crate) fn stop_audition(&mut self) {
        self.stop_sample_player();
        if let Some(task) = self.audition.take() {
            if let Some(ready) = task.replay() {
                self.preset_preview.remember(ready);
            }
            self.notice = None;
        }
        self.preset_preview.retire();
        self.requests
            .retain(|request| !matches!(request, Request::DeviceAudition(..)));
    }

    fn dismiss_device_audition(&mut self) {
        if self.audition.is_some()
            || self
                .requests
                .iter()
                .any(|request| matches!(request, Request::DeviceAudition(..)))
        {
            self.stop_audition();
            self.notice = None;
        }
    }

    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        selected_track: Option<TrackId>,
        start_beat: f64,
    ) {
        self.show_with_target(
            ui,
            BrowserTarget {
                session,
                selected_track,
                plugins: &[],
                plugin_visibility: &Default::default(),
                master_selected: false,
                blocked: false,
            },
            start_beat,
        );
    }

    pub(crate) fn show_with_target(
        &mut self,
        ui: &mut Ui,
        target: BrowserTarget<'_>,
        start_beat: f64,
    ) -> Vec<Command> {
        self.show_with_controls(ui, target, start_beat, Controls::default())
    }

    pub(crate) fn show_with_controls(
        &mut self,
        ui: &mut Ui,
        target: BrowserTarget<'_>,
        start_beat: f64,
        controls: Controls<'_>,
    ) -> Vec<Command> {
        let session = target.session;
        self.sync_preset_preview_generation(session.stamp().generation);
        if !self.folders.in_settings {
            self.confirm_removal(ui.ctx());
        }
        self.devices.drop_empty_category(&target);
        let selected_track = target.selected_track;
        let mut commands = Vec::new();
        let margin = if self.folded { fold::FOLDED_MARGIN } else { 10 };
        let scope = theme::panel(theme::PANEL, margin, 9).show(ui, |ui| {
            if ui.available_height().is_finite() {
                ui.set_min_height(ui.available_height());
            }
            ui.set_min_width(ui.available_width());
            let right = self.side == crate::workspace_ui::dock::BrowserSide::Right;
            let layout = if right {
                egui::Layout::right_to_left(egui::Align::Min)
            } else {
                egui::Layout::left_to_right(egui::Align::Min)
            };
            let tr = &Translation::shared(ui.ctx());
            ui.allocate_ui_with_layout(ui.available_size_before_wrap(), layout, |ui| {
                self.show_rail(ui, right);
                if self.folded {
                    return;
                }
                ui.vertical(|ui| {
                    ui.set_min_width(ui.available_width());
                    let generation = session.stamp().generation;
                    let preview_tab = matches!(
                        self.tab,
                        Tab::Instruments | Tab::AudioEffects | Tab::MidiEffects | Tab::Presets
                    );
                    let mut preview_rows =
                        audition::rows::Rows::begin(ui, &mut self.preset_preview);
                    let (source_changed, playing) = if preview_tab
                        && (self.preset_preview.current.is_some() || self.audition.is_some())
                    {
                        egui::TopBottomPanel::bottom(ui.id().with("browser-preset-preview"))
                            .resizable(false)
                            .frame(egui::Frame::NONE)
                            .show_inside(ui, |ui| {
                                self.show_preset_preview(ui, generation, target.blocked)
                            })
                            .inner
                    } else {
                        (false, false)
                    };
                    if let Some(error) = &self.settings_error {
                        ui.label(theme::secondary(error).color(theme::role("Warning")));
                    }
                    for notice in self
                        .notice
                        .iter()
                        .filter(|_| self.audition.is_none())
                        .chain(
                            self.import_graph_notice
                                .iter()
                                .map(|notice| &notice.message),
                        )
                    {
                        match notice {
                            Ok(status) => ui.label(
                                theme::secondary(tr.text(status)).color(theme::role("TextMuted")),
                            ),
                            Err(error) => ui.label(
                                theme::secondary(tr.text(error)).color(theme::role("Danger")),
                            ),
                        };
                    }
                    if let Some(pending) = self
                        .pending
                        .as_ref()
                        .filter(|pending| pending.can_land(session))
                    {
                        let name = pending.name();
                        ui.label(theme::secondary(tr.format("Preparing {0}…", &[&name])));
                    }
                    if let Some(name) = self.processing_audio_import(session) {
                        ui.label(theme::secondary(tr.format("Processing… {0}", &[name])));
                    }
                    let show_tab = |ui: &mut Ui| match self.tab {
                        Tab::Files => {
                            ui.spacing_mut().item_spacing.y = 4.0;
                            ui.spacing_mut().interact_size.y = 20.0;
                            self.show_files(ui, session, selected_track, start_beat)
                        }
                        Tab::Presets => {
                            let storage_available =
                                self.mcp_preset_store_available() && !target.blocked;
                            self.presets.show(
                                ui,
                                &target,
                                (&self.preferences.presets, &self.preferences.preset_trash),
                                storage_available,
                                &mut preview_rows,
                                |ui| {
                                    self.dirty |= devices::view_menu(
                                        ui,
                                        &mut self.preferences.devices,
                                        &mut self.devices.tag_editor,
                                        |_| {},
                                    );
                                },
                            );
                        }
                        Tab::Projects => {
                            self.show_projects(ui, session.document().root());
                        }
                        Tab::Settings => self.show_settings(ui),
                        Tab::TrackInspector => {
                            commands = self.track_inspector.show(ui, &target, controls.inspector)
                        }
                        Tab::Modular => self.modular.show(
                            ui,
                            &target,
                            &mut self.query,
                            self.preferences.devices.type_tags,
                            |ui| {
                                self.dirty |= devices::view_menu(
                                    ui,
                                    &mut self.preferences.devices,
                                    &mut self.devices.tag_editor,
                                    |_| {},
                                );
                            },
                        ),
                        Tab::Map => {
                            if let Some(monitor) = controls.monitor {
                                monitor.show_mappings(ui, session, selected_track);
                            }
                        }
                        Tab::History => self.history.show(ui, session, controls.history),
                        Tab::Instruments | Tab::AudioEffects | Tab::MidiEffects => {
                            if self.tab == Tab::Instruments && !self.mosaic_rows.is_empty() {
                                self.show_mosaic_files(ui, session.stamp(), target.blocked);
                                if self.tab == Tab::Files {
                                    return;
                                }
                            }
                            let stage = match self.tab {
                                Tab::Instruments => DeviceKind::Instrument,
                                Tab::AudioEffects => DeviceKind::Audio,
                                _ => DeviceKind::Midi,
                            };
                            if stage == DeviceKind::Instrument {
                                self.update_packs(ui.ctx());
                            }
                            let (changed, edits, saved) = self.devices.show(
                                ui,
                                stage,
                                &target,
                                &mut self.preferences.devices,
                                &self.saved_devices,
                                &mut preview_rows,
                            );
                            if let Some(saved) = saved {
                                self.requests.push(Request::SavedDevice(saved));
                            }
                            self.dirty |= changed;
                            commands = edits;
                        }
                    };
                    if preview_tab {
                        let id = ui.make_persistent_id("browser-preview-result-rows");
                        ui.scope_builder(egui::UiBuilder::new().id(id), show_tab);
                    } else {
                        show_tab(ui);
                    }
                    self.dirty |= self
                        .devices
                        .finish_view_menu(ui.ctx(), &mut self.preferences.devices);
                    if self.tab != Tab::TrackInspector {
                        commands.extend(self.track_inspector.finish_name(&target));
                    }
                    if preview_tab
                        && !target.blocked
                        && commands.is_empty()
                        && !preview_rows.dismiss
                    {
                        self.select_preview_row(
                            ui,
                            preview_rows,
                            generation,
                            source_changed && playing,
                        );
                    } else if preview_tab {
                        self.dismiss_device_audition();
                        self.preset_preview.reset_selection();
                    }
                });
            });
        });
        if self.folded {
            return commands;
        }
        self.tool_bounds = matches!(self.tab, Tab::Map | Tab::History)
            .then(|| scope.response.rect.intersect(ui.clip_rect()));
        if matches!(self.tab, Tab::Files | Tab::Settings)
            && !self.folders.in_settings
            && ui.input(|input| {
                input
                    .pointer
                    .hover_pos()
                    .is_some_and(|p| scope.response.rect.intersect(ui.clip_rect()).contains(p))
            })
        {
            let (folders, mut files): (Vec<_>, Vec<_>) = ui.input(|input| {
                input
                    .raw
                    .dropped_files
                    .iter()
                    .filter_map(|file| file.path.as_ref())
                    .cloned()
                    .partition(|path| path.is_dir())
            });
            if !folders.is_empty() {
                self.requests
                    .push(Request::Folder(folders::Action::Add(folders)));
            }
            if self.tab == Tab::Files {
                files.retain(|path| supported(path) || mosaic::supported(path));
                if files.len() == 1 && mosaic::supported(&files[0]) {
                    mosaic::Instrument::external(files.remove(0), session.stamp()).queue(ui.ctx());
                } else if files.iter().any(|path| mosaic::supported(path)) {
                    self.notice = Some(Err("Drop one Mosaic instrument at a time.".into()));
                } else if !files.is_empty() {
                    self.requests.push(Request::DropFiles(
                        files,
                        Self::destination(session, selected_track, start_beat),
                    ));
                }
            }
        }
        commands
    }

    fn show_rail(&mut self, ui: &mut Ui, right: bool) {
        ui.allocate_ui_with_layout(
            vec2(40.0, ui.available_height()),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                let tr = Translation::shared(ui.ctx());
                ui.spacing_mut().button_padding.x = 2.0;
                ui.spacing_mut().item_spacing.y = 3.0;
                egui::ScrollArea::vertical()
                    .id_salt("browser rail")
                    .max_height((ui.available_height() - fold::KEY_HEIGHT).max(24.0))
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        for (tab, name) in [
                            (Tab::Instruments, "Instruments"),
                            (Tab::AudioEffects, "Audio Effects"),
                            (Tab::MidiEffects, "MIDI Effects"),
                            (Tab::Modular, "Modular"),
                            (Tab::Files, "Files"),
                            (Tab::Presets, "Presets"),
                            (Tab::Projects, "Projects"),
                            (Tab::Map, "Map"),
                            (Tab::History, "History"),
                            (Tab::Settings, "Settings"),
                            (Tab::TrackInspector, "Track inspector"),
                        ] {
                            if tab == Tab::Modular && !self.in_modular {
                                continue;
                            }
                            if matches!(tab, Tab::Files | Tab::Map | Tab::TrackInspector) {
                                ui.separator();
                            }
                            let active = self.tab == tab && !self.folded;
                            let response = ui
                                .push_id(name, |ui| {
                                    ui.add_sized(
                                        [40.0, 24.0],
                                        egui::Button::new("").selected(active),
                                    )
                                })
                                .inner;
                            let name = tr.text(name);
                            let response = crate::workspace_ui::project_focus(ui, response);
                            if response.has_focus() {
                                egui::Tooltip::for_widget(&response).show(|ui| ui.label(name));
                            } else {
                                response.clone().on_hover_text(name);
                            }
                            paint_rail_icon(ui, &response, tab, active);
                            response.widget_info(|| {
                                egui::WidgetInfo::selected(
                                    egui::WidgetType::SelectableLabel,
                                    true,
                                    active,
                                    name,
                                )
                            });
                            let anchor = match tab {
                                Tab::Instruments => "ui:browser.tab.instruments",
                                Tab::AudioEffects => "ui:browser.tab.audio-effects",
                                Tab::MidiEffects => "ui:browser.tab.midi-effects",
                                Tab::Files => "ui:browser.tab.files",
                                Tab::Presets => "ui:browser.tab.presets",
                                Tab::Projects => "ui:browser.tab.projects",
                                Tab::History => "ui:browser.tab.history",
                                Tab::Map => "ui:browser.tab.midi-map",
                                Tab::Modular => "ui:browser.tab.modular",
                                Tab::TrackInspector => "ui:browser.tab.track",
                                Tab::Settings => "ui:browser.settings",
                            };
                            crate::connections::assistant_manual::outline(ui, &response, anchor);
                            if active {
                                let x = if right {
                                    response.rect.left() + 1.0
                                } else {
                                    response.rect.right() - 1.0
                                };
                                ui.painter().vline(
                                    x,
                                    response.rect.y_range().shrink(2.0),
                                    Stroke::new(2.0, theme::color(theme::AMBER)),
                                );
                            }
                            if response.clicked() {
                                self.devices.clear_notice();
                                self.select_tab(tab);
                                self.set_folded(false, true);
                                if tab == Tab::Files {
                                    self.files.focus_list = true;
                                }
                            }
                        }
                    });
                self.fold_key(ui);
            },
        );
    }

    fn show_files(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        selected_track: Option<TrackId>,
        start_beat: f64,
    ) {
        let tr = &Translation::shared(ui.ctx());
        let (count_rect, search) = results::search(
            ui,
            egui::TextEdit::singleline(&mut self.query).id_salt("sample-browser-query"),
            "Search files and tags",
            |ui| {
                let warp_loops = &mut self.preferences.warp_loops;
                let match_key = &mut self.preferences.match_key;
                let mut drop_changed = false;
                let view_changed = devices::view_menu(
                    ui,
                    &mut self.preferences.devices,
                    &mut self.devices.tag_editor,
                    |ui| {
                        drop_changed = sample_drop_options(ui, warp_loops, match_key);
                        ui.separator();
                    },
                );
                self.dirty |= view_changed | drop_changed;
            },
        );
        crate::connections::assistant_manual::outline(ui, &search, "ui:browser.search");
        let mut filter_changed = search.changed();
        let mut mode = if self.files.key == Some(KeyAction::EditPath) {
            Mode::Browse
        } else {
            self.files.mode
        };
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.spacing_mut().button_padding.x = 3.0;
            ui.selectable_value(&mut mode, Mode::Tree, tr.text("Tree"));
            ui.selectable_value(&mut mode, Mode::Browse, tr.text("Browse"));
            if mode == Mode::Tree
                && ui
                    .checkbox(
                        &mut self.preferences.favorites_only,
                        egui::RichText::new(tr.text("Favorites only")).size(12.0),
                    )
                    .changed()
            {
                self.dirty = true;
                filter_changed = true;
            }
        });
        if mode != self.files.mode {
            let default = self.default_folder().cloned();
            self.files.change_mode(mode, default);
            self.preferences.browse_mode = mode == Mode::Browse;
            if mode == Mode::Browse {
                self.index.clear_filters();
            }
            self.dirty = true;
            if self.files.cursor.is_none() {
                self.select_sample(None);
            }
            self.files.focus_list = true;
        }
        results::controls(ui, "sample-browser-controls", |ui| {
            self.show_file_navigation(ui);
            ui.horizontal_wrapped(|ui| {
                if ui.small_button(tr.text("Import audio…")).clicked() {
                    self.requests.push(Request::ChooseFile { new_track: false });
                }
                if mode == Mode::Tree && ui.small_button(tr.text("Add folder…")).clicked() {
                    self.requests.push(Request::ChooseFolder);
                }
                if mode == Mode::Browse
                    && let Some(folder) = &self.files.location
                    && self.files.listed_folder(folder)
                    && !self.in_approved_folder(folder)
                    && ui.small_button(tr.text("Add this folder")).clicked()
                {
                    self.requests
                        .push(Request::Folder(folders::Action::AddShown(folder.clone())));
                }
                if !session.document().warnings().is_empty()
                    && ui
                        .add_enabled(
                            self.relink.is_none(),
                            theme::quiet_button(tr.text("Relink WAV…")),
                        )
                        .on_hover_text(tr.text(
                            "Restore missing samples matching the audio content of a selected WAV.",
                        ))
                        .clicked()
                {
                    self.requests.push(Request::Relink);
                }
            });
            filter_changed |= self.index.similar_control(ui);
            if mode == Mode::Tree
                && (!self.library.is_empty() || self.index.filtered())
                && self.index.controls(ui, session.document(), start_beat)
            {
                filter_changed = true;
            }
            self.index.status(ui);
        });
        self.files.scroll_to_top |= filter_changed;
        let key = self.files.key.take();
        let mut focus_list = std::mem::take(&mut self.files.focus_list);
        let query = normalize(&self.query);
        let query = query.trim();
        let terms: Vec<_> = query.split_whitespace().collect();
        let mut entries = if self.files.mode == Mode::Browse && self.index.similar().is_none() {
            self.files.browse_rows(
                &self.library,
                |path| folders::matches(&self.preferences, path, query),
                |entry| {
                    entry.matches(
                        &terms,
                        self.preferences
                            .tags
                            .get(&entry.path)
                            .map_or(&[], Vec::as_slice),
                    )
                },
                Some(terms.as_slice()),
            )
        } else if self.preferences.favorites_only
            || self.files.roots.is_empty()
            || self.index.similar().is_some()
        {
            self.matching_samples()
                .into_iter()
                .map(|entry| Row::file(entry, 0))
                .collect()
        } else {
            let filtered = self.index.filtered();
            let matches = (filtered || !query.is_empty()).then(|| self.matching_samples());
            let single = match self.preferences.roots.as_slice() {
                [root] if !self.folders.unavailable.contains(root) => Some(root.as_path()),
                _ => None,
            };
            self.files
                .tree_rows(&self.library, matches.as_deref(), single, |path| {
                    // The name of a folder never passes a filter (LibraryRows.cs 50-52).
                    !filtered && folders::matches(&self.preferences, path, query)
                })
        };
        if !self.index.filtered() {
            let favorites_only = self.files.mode == Mode::Tree && self.preferences.favorites_only;
            kit_samples::rows(
                &mut entries,
                &self.files,
                !terms.is_empty(),
                favorites_only,
                |entry| {
                    (!favorites_only || self.preferences.favorites.contains(&entry.path))
                        && self.sample_matches(entry, &terms)
                },
            );
        }
        results::count(ui, count_rect, entries.len(), "Matching files and folders");
        let files = entries.iter().filter(|row| row.file.is_some()).count();
        let scanning = (!self.scans.is_empty()).then_some("Scanning folders…");
        // StatusFor (BrowserView.cs:660-687) counts the folders of an unfiltered tree as well.
        let samples = if mode == Mode::Tree && !self.index.filtered() {
            entries.len()
        } else {
            files
        };
        ui.scope(|ui| {
            ui.spacing_mut().interact_size.y = 0.0;
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.horizontal(|ui| {
                results::status(ui, samples, ("{0} samples", "{0} sample"), scanning);
                let progress = self.index.progress(&Translation::shared(ui.ctx()));
                if let Some(progress) = progress.filter(|_| mode == Mode::Tree) {
                    ui.label(theme::secondary(progress));
                }
            });
        });
        if mode == Mode::Tree
            && files == 0
            && !entries.is_empty()
            && self.files.roots.is_empty()
            && self.files.location.is_none()
            && query.is_empty()
        {
            results::empty(
                ui,
                20.0,
                (
                    "No local folders",
                    "Choose Add folder to browse a local folder containing audio or MIDI files.",
                ),
            );
        }
        let empty = entries.is_empty().then(|| {
            if mode == Mode::Browse && self.files.loading() {
                (
                    "Reading folder…",
                    "The file list will appear when the folder is ready.",
                )
            } else if mode == Mode::Browse && self.files.listing_failed() {
                (
                    "Cannot read this folder",
                    "Check its location and permissions.",
                )
            } else if self.index.filtered() && self.index.analysing() {
                (
                    "No matches yet",
                    "Sample analysis is still running. More matches may appear as it progresses.",
                )
            } else if !query.is_empty()
                || self.index.filtered()
                || (self.files.mode == Mode::Tree && self.preferences.favorites_only)
            {
                results::NO_MATCHES
            } else if self.files.mode == Mode::Browse && self.files.location.is_some() {
                if self.files.location.as_ref().is_some_and(|path| {
                    self.folders
                        .unavailable
                        .iter()
                        .any(|root| path.starts_with(root))
                }) {
                    (
                        "Cannot read this folder",
                        "Reconnect the folder and try again.",
                    )
                } else {
                    (
                        "No audio or MIDI files here",
                        "Browse another folder or add audio or MIDI files to this folder.",
                    )
                }
            } else {
                (
                    "No samples yet",
                    "Choose Add folder to browse a local folder containing audio or MIDI files.",
                )
            }
        });

        let available = results::height(ui);
        let current = self.files.cursor.as_deref().and_then(|path| {
            entries
                .iter()
                .position(|row| row.path == path && row.selectable())
        });
        let filtered_out = filter_changed
            && current.is_none()
            && self.selected.is_some()
            && self.selected == self.files.cursor;
        let project_file = self
            .files
            .project_source
            .as_ref()
            .map(|entry| entry.path.as_path());
        let details_height = if current.is_some()
            && self.selected.is_some()
            && self.selected.as_deref() != project_file
        {
            (available - 64.0).clamp(0.0, 166.0)
        } else {
            0.0
        };
        let height = (available - details_height - 12.0).max(0.0);
        let focused = ui.memory(|memory| memory.has_focus(files_focus()));
        let key = (height > 0.0).then_some(key).flatten();
        let next = next_row(&entries, current, key, &self.files);
        let selected = next.or(current);
        let mut selection = next.map(|index| {
            (
                entries[index].path.to_owned(),
                entries[index].file.is_some(),
            )
        });
        let mut open = None;
        let mut toggle = None;
        let mut insert = None;
        let mut audition = None;
        let mut similar = None;
        if let Some(index) = selected {
            let row = &entries[index];
            match key {
                Some(KeyAction::Enter) if row.file.is_none() && self.files.mode == Mode::Browse => {
                    open = Some(row.path.to_owned());
                }
                Some(KeyAction::Enter) if row.file.is_none() => toggle = Some(row.path.to_owned()),
                Some(KeyAction::Right)
                    if self.files.mode == Mode::Tree
                        && next.is_none()
                        && row.file.is_none()
                        && !self.files.expanded.contains(row.path) =>
                {
                    toggle = Some(row.path.to_owned());
                }
                Some(KeyAction::Left)
                    if self.files.mode == Mode::Tree
                        && next.is_none()
                        && self.files.expanded.contains(row.path) =>
                {
                    toggle = Some(row.path.to_owned());
                }
                Some(KeyAction::Enter)
                    if Some(row.path) != project_file
                        && (is_midi(row.path) || mosaic::supported(row.path)) =>
                {
                    insert = Some(row.path.to_owned());
                }
                Some(KeyAction::Audition)
                    if row.file.is_some() && Some(row.path) != project_file =>
                {
                    audition = Some(row.path.to_owned())
                }
                _ => {}
            }
        }

        let row_height = 28.0;
        let metadata_width = FILE_METADATA_WIDTH + 2.0 * ui.spacing().item_spacing.x;
        let row_spacing = row_height + ui.spacing().item_spacing.y;
        let mut list = egui::ScrollArea::vertical()
            .id_salt("sample-browser-results")
            .min_scrolled_height(0.0)
            .max_height(height);
        if self.files.scroll_to_top {
            list = list.vertical_scroll_offset(0.0);
        }
        if let Some(index) = next.or(selected.filter(|_| self.files.scroll_to_cursor)) {
            let top = index as f32 * row_spacing;
            let offset = self.files.scroll_offset;
            list = list.vertical_scroll_offset(
                offset.clamp((top + row_spacing - height).max(0.0).min(top), top),
            );
        }
        let mut folder_action = None;
        let mut reveal_file = None;
        let mut copied = false;
        let mut dragging_kit = false;
        let mut clear_selection = false;
        let type_tags = self.preferences.devices.type_tags;
        let show_rows = |ui: &mut Ui, rows: std::ops::Range<usize>| {
            for index in rows {
                let row = &entries[index];
                if let Some(file) = row.other {
                    let title = file.name.to_string_lossy();
                    let response = ui
                        .horizontal(|ui| {
                            navigation::file_icon(ui, None);
                            let width = ui.available_width();
                            let metadata = width >= 170.0;
                            let name_width = if metadata {
                                width - metadata_width
                            } else {
                                width
                            };
                            ui.add_sized(
                                [name_width.max(1.0), row_height],
                                egui::Label::new(theme::secondary(title.as_ref()))
                                    .selectable(false)
                                    .truncate(),
                            );
                            if metadata {
                                for (text, width) in file_metadata(tr, row.path, file.bytes) {
                                    ui.add_sized(
                                        [width, row_height],
                                        egui::Label::new(text).selectable(false).truncate(),
                                    );
                                }
                            }
                        })
                        .response;
                    if let Some(folder) = self.files.location.as_ref() {
                        let response = ui.interact(
                            response.rect,
                            ui.id().with((folder, &file.name)),
                            Sense::click() - Sense::focusable_noninteractive(),
                        );
                        if response.clicked() {
                            focus_list = true;
                            clear_selection = true;
                        }
                        response.context_menu(|ui| {
                            results::menu_header(ui, &title, "File");
                            copied |= file_location_menu(
                                ui,
                                &folder.join(&file.name),
                                true,
                                &mut reveal_file,
                            );
                        });
                    }
                    continue;
                }
                let kit_sound = kit_samples::Sound::find(row.path);
                let file_path = browser_file_path(row.path, kit_sound);
                ui.push_id(row.path, |ui| {
                    ui.horizontal(|ui| {
                        let tree =
                            self.files.mode == Mode::Tree && !self.preferences.favorites_only;
                        if tree {
                            ui.add_space((row.depth.min(8) * 12) as f32);
                            if row.file.is_none()
                                && self.files.has_children(row.path)
                                && query.is_empty()
                                && !self.index.filtered()
                            {
                                let expanded = self.files.expanded.contains(row.path);
                                if ui
                                    .add(
                                        egui::Button::new(if expanded { "▾" } else { "▸" }).sense(
                                            Sense::click() - Sense::focusable_noninteractive(),
                                        ),
                                    )
                                    .on_hover_text(if expanded {
                                        tr.text("Collapse folder")
                                    } else {
                                        tr.text("Expand folder")
                                    })
                                    .clicked()
                                {
                                    selection = Some((row.path.to_owned(), false));
                                    toggle = Some(row.path.to_owned());
                                    focus_list = true;
                                }
                            }
                        }
                        if mode == Mode::Browse && row.file.is_some() {
                            navigation::file_icon(ui, Some(row.path));
                        }
                        let title = row.file.map_or_else(
                            || {
                                let name = folders::label(&self.preferences, row.path);
                                if row.path == Path::new(kit_samples::ROOT) {
                                    tr.text(name)
                                } else {
                                    name
                                }
                            },
                            |entry| {
                                kit_sound
                                    .and_then(kit_samples::Sound::file_name)
                                    .unwrap_or(&entry.name)
                            },
                        );
                        let source =
                            row.file.is_some() && self.clip_source.as_deref() == Some(row.path);
                        let child = row.depth > 0
                            || (tree
                                && self.preferences.roots.len() == 1
                                && row.path.is_absolute())
                            || (self.files.mode == Mode::Browse
                                && row.file.is_some_and(|file| file.bytes.is_some()));
                        let mut name = if child {
                            theme::secondary(title)
                        } else if row.file.is_none() && !tree {
                            let drive = self.files.location.is_none()
                                && self
                                    .files
                                    .volumes
                                    .as_ref()
                                    .is_some_and(|v| v.iter().any(|p| p == row.path));
                            theme::strong(
                                if drive {
                                    format!("▣ {title}")
                                } else {
                                    format!("▸ {title}")
                                },
                                12.0,
                            )
                        } else {
                            theme::strong(title, 12.0)
                        };
                        if !row.selectable() || self.folders.unavailable.contains(row.path) {
                            name = name.color(theme::color(theme::SUBTLE));
                        } else if source {
                            name = name.color(theme::color(theme::AMBER));
                        }
                        let sense = if !row.selectable() {
                            Sense::hover()
                        } else if row.file.is_some() || self.maps_folder(row.path) {
                            Sense::click_and_drag() - Sense::focusable_noninteractive()
                        } else {
                            Sense::click() - Sense::focusable_noninteractive()
                        };
                        let facts = self.index.facts(row.path);
                        let caption = facts.map(sample_index::caption).unwrap_or_default();
                        let width = ui.available_width();
                        let bytes = row
                            .file
                            .and_then(|file| file.bytes)
                            .filter(|_| self.files.mode == Mode::Browse && width >= 170.0);
                        let text_width = width - if bytes.is_some() { metadata_width } else { 0.0 };
                        let mut atoms = egui::Atoms::default();
                        if let Some(bytes) = bytes {
                            let height =
                                ui.fonts_mut(|fonts| fonts.row_height(&theme::readable(12.0)));
                            if !caption.is_empty() && text_width >= 104.0 {
                                let width = (text_width * 0.4).min(78.0);
                                atoms.push_right(
                                    theme::secondary(caption)
                                        .atom_size(vec2(width, height))
                                        .atom_max_width(width),
                                );
                            }
                            for (text, width) in file_metadata(tr, row.path, bytes) {
                                atoms.push_right(
                                    text.atom_size(vec2(width, height)).atom_max_width(width),
                                );
                            }
                        } else if row.file.is_some() {
                            // SampleTag (BrowserView.cs:985-990): what the index heard, or the type.
                            let tag = Some(caption)
                                .filter(|caption| !caption.is_empty())
                                .or_else(|| file_extension(row.path).filter(|_| type_tags));
                            if let Some(tag) =
                                tag.and_then(|tag| results::row_tag(ui, &name, &tag, width))
                            {
                                atoms.push_right(tag);
                            }
                        }
                        let tagged = !atoms.is_empty();
                        atoms.push_left(name.atom_grow(tagged));
                        let response = ui.add_sized(
                            [width.max(1.0), row_height],
                            egui::Button::new(atoms)
                                .sense(sense)
                                .selected(Some(index) == selected)
                                .truncate(),
                        );
                        if source {
                            ui.painter().vline(
                                response.rect.left() + 2.0,
                                response.rect.shrink(4.0).y_range(),
                                Stroke::new(2.0, theme::color(theme::AMBER)),
                            );
                        }
                        if row.file.is_some() && (source || tagged) {
                            ui.ctx().accesskit_node_builder(response.id, |node| {
                                // egui joins all text atoms into the button name, including metadata.
                                let details = node
                                    .label()
                                    .and_then(|label| label.strip_prefix(title))
                                    .unwrap_or_default()
                                    .trim();
                                let description = match (source, details.is_empty()) {
                                    (true, false) => {
                                        format!(
                                            "{}, {details}",
                                            tr.text("Source of the selected audio clip")
                                        )
                                    }
                                    (true, true) => {
                                        tr.text("Source of the selected audio clip").to_owned()
                                    }
                                    (false, _) => details.to_owned(),
                                };
                                node.set_label(title);
                                node.set_description(description);
                            });
                        }
                        if response.clicked() {
                            focus_list = true;
                            selection = Some((row.path.to_owned(), row.file.is_some()));
                            if self.files.mode == Mode::Browse && row.file.is_none() {
                                open = Some(row.path.to_owned());
                            }
                        }
                        response.context_menu(|ui| {
                            if !file_path.is_some_and(Path::is_absolute) {
                                return;
                            }
                            let kind = if row.file.is_none() {
                                "Folder"
                            } else if mosaic::supported(row.path) {
                                "Mosaic instrument"
                            } else if is_midi(row.path) {
                                "MIDI file"
                            } else {
                                "Sample"
                            };
                            results::menu_header(ui, title, kind);
                            if row.file.is_none()
                                && self.files.mode == Mode::Browse
                                && ui.button(tr.text("Open")).clicked()
                            {
                                open = Some(row.path.to_owned());
                                focus_list = true;
                                ui.close();
                            }
                            if row.file.is_none()
                                && mode == Mode::Browse
                                && self.files.listed_folder(row.path)
                                && !self.in_approved_folder(row.path)
                                && ui.button(tr.text("Add to sample folders")).clicked()
                            {
                                folder_action =
                                    Some(folders::Action::AddShown(row.path.to_owned()));
                                ui.close();
                            }
                            if row.file.is_none()
                                && self.maps_folder(row.path)
                                && ui
                                    .button("Create multisample…")
                                    .on_hover_text("Map the samples of this folder by their names")
                                    .clicked()
                            {
                                crate::multisample::Request {
                                    stamp: session.stamp(),
                                    inputs: vec![row.path.to_owned()],
                                    card: None,
                                    from_library: true,
                                }
                                .queue(ui.ctx());
                                ui.close();
                            }
                            if self.preferences.roots.iter().any(|root| root == row.path)
                                && let Some(action) = self.folder_buttons(ui, row.path)
                            {
                                folder_action = Some(action);
                                ui.close();
                            }
                            let kit_folder = kit_samples::is_folder(row.path);
                            if row.file.is_none()
                                && !kit_folder
                                && !self.preferences.roots.iter().any(|root| root == row.path)
                                && ui.button(results::show_in(tr)).clicked()
                            {
                                folder_action = Some(folders::Action::Reveal(row.path.to_owned()));
                                ui.close();
                            }
                            if row.file.is_some()
                                && supported(row.path)
                                && self.in_approved_folder(row.path)
                                && row.path.to_str().is_some()
                                && ui.button(tr.text("Show similar sounds")).clicked()
                            {
                                similar = Some(row.path.to_owned());
                                ui.close();
                            }
                            copied |= file_location_menu(
                                ui,
                                row.path,
                                kit_folder
                                    || (row.file.is_some() && Some(row.path) != project_file),
                                &mut reveal_file,
                            );
                        });
                        if let Some(entry) = row.file {
                            if row.selectable() && Some(row.path) != project_file {
                                if let Some(sound) = kit_sound {
                                    dragging_kit |= response.drag_started();
                                    response.dnd_set_drag_payload(kit_samples::Drag {
                                        sound,
                                        stamp: session.stamp(),
                                    });
                                } else if mosaic::supported(&entry.path) {
                                    response.dnd_set_drag_payload(mosaic::Instrument::new(
                                        &entry.path,
                                        session.stamp(),
                                    ));
                                } else if is_midi(&entry.path) {
                                    response.dnd_set_drag_payload(BrowserMidi(entry.path.clone()));
                                } else {
                                    response.dnd_set_drag_payload(BrowserAudio(entry.path.clone()));
                                }
                                if response.double_clicked() {
                                    insert = Some(entry.path.clone());
                                }
                            }
                            let mut heard = self.index.describe(row.path);
                            if !heard.is_empty() {
                                heard = format!("{title} · {heard}\n");
                            }
                            response.on_hover_text(format!(
                                "{heard}{}\n{}",
                                entry.detail,
                                file_path.unwrap_or(&entry.path).display()
                            ));
                        } else {
                            if self.maps_folder(row.path) {
                                response.dnd_set_drag_payload(mosaic::Folder(row.path.to_owned()));
                            }
                            if self.files.mode == Mode::Tree && response.double_clicked() {
                                toggle = Some(row.path.to_owned());
                            }
                            response
                                .on_hover_text(file_path.unwrap_or(row.path).display().to_string());
                        }
                    });
                });
            }
        };
        let output = if let Some(message) = empty {
            list.vertical_scroll_offset(0.0)
                .auto_shrink([false; 2])
                .show_viewport(ui, |ui, viewport| {
                    results::empty(ui, viewport.height(), message)
                })
        } else {
            list.show_rows(ui, row_height, entries.len(), show_rows)
        };
        if height > 0.0 {
            let focus = ui.interact(
                output.inner_rect,
                files_focus(),
                Sense::focusable_noninteractive(),
            );
            if focus_list {
                focus.request_focus();
            }
            ui.memory_mut(|memory| {
                memory.set_focus_lock_filter(
                    files_focus(),
                    egui::EventFilter {
                        vertical_arrows: true,
                        horizontal_arrows: true,
                        ..Default::default()
                    },
                )
            });
            if focused {
                ui.painter().rect_stroke(
                    output.inner_rect,
                    2.0,
                    Stroke::new(1.0, ui.visuals().selection.stroke.color),
                    egui::StrokeKind::Inside,
                );
            }
        }

        if dragging_kit {
            self.stop_sample_player();
        }
        if let Some(action) = folder_action {
            self.requests.push(Request::Folder(action));
        }
        if copied {
            self.notice = Some(Ok(tr.text("Path copied").into()));
        }
        if let Some(path) = reveal_file {
            self.requests.push(Request::RevealFile(path));
        }
        self.files.scroll_offset = output.state.offset.y;
        self.files.scroll_to_cursor = false;
        self.files.scroll_to_top = false;
        if let Some(path) = similar {
            if self.index.facts(&path).is_none() && !self.index.analysing() {
                self.index.reset(self.roots().cloned().collect());
            }
            self.index.find_similar(path);
            ui.ctx().request_repaint();
            self.files.scroll_to_top = true;
            self.query.clear();
        }
        if clear_selection || (filtered_out && selection.is_none()) {
            self.files.cursor = None;
            self.select_sample(None);
        } else if let Some((path, file)) = selection {
            self.files.cursor = Some(path.clone());
            self.select_sample(file.then_some(path));
        }
        if let Some(path) = toggle
            && query.is_empty()
            && !self.index.filtered()
            && self.files.has_children(&path)
            && !self.files.expanded.remove(&path)
        {
            self.files.expanded.insert(path);
        }
        if let Some(folder) = open {
            self.browse_to(Some(folder));
        }
        if let Some(path) = audition {
            self.requests.push(Request::Prepare {
                source: path,
                from_library: true,
                intent: Intent::Audition,
            });
        }
        if let Some(path) = insert {
            if mosaic::supported(&path) {
                let alt = ui.input(|input| input.modifiers.alt);
                let target = device_drop::Target::activation(session, selected_track, alt);
                mosaic::Instrument::new(&path, session.stamp()).place(ui.ctx(), target);
            } else if is_midi(&path) {
                self.midi_open = Some(path);
            } else {
                self.insert_sample(
                    ui.ctx(),
                    path,
                    Self::destination(session, selected_track, start_beat),
                );
            }
        }

        if let Some(path) = self.selected.clone()
            && details_height > 0.0
        {
            ui.separator();
            egui::ScrollArea::vertical()
                .id_salt("sample-browser-details")
                .min_scrolled_height(0.0)
                .max_height(details_height)
                .show(ui, |ui| {
                    self.show_sample_details(ui, session, selected_track, start_beat, path)
                });
        }
    }

    fn insert_sample(&mut self, ctx: &Context, path: PathBuf, destination: Destination) {
        if let Some(sound) = kit_samples::Sound::find(&path) {
            self.stop_sample_player();
            kit_samples::Drag {
                sound,
                stamp: destination.stamp,
            }
            .import(ctx, destination.target);
        } else {
            self.request_drop(
                AudioDrop::Library(path),
                destination.stamp,
                destination.target,
            );
        }
    }

    fn reload_sample(&mut self, auto: bool) {
        let selection = self
            .selected
            .as_ref()
            .filter(|path| {
                kit_samples::Sound::find(path).is_some()
                    || (supported(path) || is_midi(path) || mosaic::supported(path))
                        && self.can_read_browser_file(path)
            })
            .cloned();
        self.sample_player.select(selection, auto);
    }

    fn can_preview_effect_sample(&self, path: &Path) -> bool {
        kit_samples::Sound::find(path).is_some()
            || (supported(path) && self.in_approved_folder(path))
    }

    fn select_sample(&mut self, selected: Option<PathBuf>) {
        if self.selected != selected {
            self.tag_input.clear();
            self.stop_audition();
            if let Some(path) = &selected
                && self.can_preview_effect_sample(path)
            {
                self.preset_preview.sample = Some(path.clone());
            }
            self.selected = selected;
            self.reload_sample(self.preferences.sample_player.auto);
        }
    }

    fn browse_to(&mut self, location: Option<PathBuf>) {
        if self.files.location != location {
            self.index.reveal(None);
        }
        self.files.go(location);
        if self.files.cursor.is_none() {
            self.select_sample(None);
        }
    }

    fn show_file_navigation(&mut self, ui: &mut Ui) {
        let tr = &Translation::shared(ui.ctx());
        if self.files.mode != Mode::Browse {
            return;
        }
        let mut action = self.files.key.filter(|key| {
            matches!(
                key,
                KeyAction::Back | KeyAction::Forward | KeyAction::Up | KeyAction::EditPath
            )
        });
        let default = self.default_folder().cloned();
        let mut jump = None;
        ui.horizontal_wrapped(|ui| {
            for (enabled, label, tooltip, key) in [
                (
                    !self.files.back.is_empty(),
                    "←",
                    tr.text("Back"),
                    KeyAction::Back,
                ),
                (
                    !self.files.forward.is_empty(),
                    "→",
                    tr.text("Forward"),
                    KeyAction::Forward,
                ),
                (
                    self.files.location.is_some(),
                    "↑",
                    tr.text("Up"),
                    KeyAction::Up,
                ),
            ] {
                if ui
                    .add_enabled(enabled, egui::Button::new(label).small())
                    .on_hover_text(tooltip)
                    .clicked()
                {
                    action = Some(key);
                }
            }
            if ui
                .add_enabled(
                    default.is_some() && self.files.location != default,
                    egui::Button::new(tr.text("Home")).small(),
                )
                .on_hover_text(tr.text("Go to the default sample folder"))
                .clicked()
            {
                jump = Some(default);
            }
            let menu = ui.menu_button(tr.text("Volumes"), |ui| {
                egui::ScrollArea::vertical()
                    .max_height(280.)
                    .show(ui, |ui| {
                        if !self.files.roots.is_empty() {
                            ui.label(theme::secondary(tr.text("Approved folders")));
                            for path in &self.files.roots {
                                if ui
                                    .button(folders::label(&self.preferences, path))
                                    .on_hover_text(path.display().to_string())
                                    .clicked()
                                {
                                    jump = Some(Some(path.clone()));
                                    self.query.clear();
                                    self.index.clear_filters();
                                    ui.close();
                                }
                            }
                            ui.separator();
                        }
                        ui.label(theme::secondary(tr.text("Browse without indexing")));
                        for path in self
                            .files
                            .volumes
                            .get_or_insert_with(user_dirs::volumes)
                            .iter()
                        {
                            let title = path.display().to_string();
                            if ui
                                .add(egui::Button::new(&title).truncate())
                                .on_hover_text(&title)
                                .clicked()
                            {
                                jump = Some(Some(path.clone()));
                                self.query.clear();
                                self.index.clear_filters();
                                ui.close();
                            }
                        }
                    });
            });
            if menu.inner.is_none() && self.files.location.is_some() {
                self.files.volumes = None;
            }
            if ui
                .small_button(tr.text("Path…"))
                .on_hover_text(tr.text("Edit path"))
                .clicked()
            {
                action = Some(KeyAction::EditPath);
            }
            if let Some(path) = &self.files.location
                && path.is_absolute()
                && let Some(path) = path.to_str()
                && ui
                    .small_button(tr.text("Copy"))
                    .on_hover_text(tr.text("Copy path"))
                    .clicked()
            {
                ui.ctx().copy_text(path.to_owned());
                self.notice = Some(Ok(tr.text("Path copied").into()));
                self.files.focus_list = true;
            }
        });
        if let Some(key) = action {
            if key == KeyAction::EditPath {
                self.files.focus_list = false;
                self.files.edit_path = Some(
                    self.files
                        .location
                        .as_deref()
                        .filter(|p| p.is_absolute())
                        .map_or_else(String::new, |p| p.display().to_string()),
                );
                self.files.focus_path = true;
            } else {
                self.files.navigate(key);
                self.index.reveal(None);
                if self.files.cursor.is_none() {
                    self.select_sample(None);
                }
                self.files.focus_list = true;
            }
        }
        if let Some(text) = &mut self.files.edit_path {
            let response = theme::text_edit(
                ui,
                egui::TextEdit::singleline(text)
                    .hint_text(tr.text("Folder or file path"))
                    .desired_width(f32::INFINITY)
                    .id_salt("browser-path"),
            );
            if std::mem::take(&mut self.files.focus_path) {
                results::focus_all(ui, &response, text);
            } else if response.lost_focus() {
                if ui.input(|input| input.key_pressed(egui::Key::Enter)) {
                    let edited = text.clone();
                    if let Some((folder, file)) =
                        self.files
                            .edit_target(&self.library, &edited, std::env::home_dir)
                    {
                        self.files.edit_path = None;
                        self.notice = None;
                        if file.is_some() || folder != self.files.location {
                            self.index.reveal(file.as_deref());
                        }
                        self.browse_to(folder);
                        if let Some(file) = file {
                            self.query.clear();
                            self.files.pending_file = Some(file);
                        }
                        self.files.focus_list = true;
                    } else {
                        self.notice = Some(Err(tr.format(
                            "Cannot open {0}. Choose an existing local folder or a supported file.",
                            &[edited.trim()],
                        )));
                        response.request_focus();
                    }
                } else {
                    self.files.edit_path = None;
                    if ui.input(|input| input.key_pressed(egui::Key::Escape)) {
                        self.files.focus_list = true;
                    }
                }
            }
        } else {
            egui::ScrollArea::horizontal()
                .id_salt("browser-breadcrumbs")
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        if ui.link(tr.text("Computer")).clicked() {
                            jump = Some(None);
                        }
                        for path in self.files.breadcrumbs() {
                            ui.label("/");
                            if ui
                                .link(folders::label(&self.preferences, path))
                                .on_hover_text(path.display().to_string())
                                .clicked()
                            {
                                jump = Some(Some(path.to_owned()));
                            }
                        }
                    });
                });
        }
        if let Some(location) = jump {
            self.browse_to(location);
            self.files.focus_list = true;
        }
        self.files.refresh_listing(ui.ctx());
        if !self.files.loading()
            && let Some(file) = self.files.pending_file.take()
            && self.can_read_browser_file(&file)
        {
            self.files.cursor = Some(file.clone());
            self.files.scroll_to_cursor = true;
            self.select_sample(Some(file));
        }
        if self.preferences.browse_mode && self.files.project_source.is_none() {
            let folder = self
                .files
                .location
                .as_ref()
                .filter(|p| p.to_str().is_some() && self.in_approved_folder(p));
            if self.preferences.browse_folder.as_ref() != folder {
                self.preferences.browse_folder = folder.cloned();
                self.dirty = true;
            }
        }
    }

    fn sample_matches(&self, entry: &Entry, terms: &[&str]) -> bool {
        self.index.accepts(&entry.path)
            && entry.matches(
                terms,
                self.preferences
                    .tags
                    .get(&entry.path)
                    .map_or(&[], Vec::as_slice),
            )
    }

    fn matching_samples(&self) -> Vec<&Entry> {
        let query = normalize(&self.query);
        let terms = query.split_whitespace().collect::<Vec<_>>();
        let matches = |entry: &&Entry| self.sample_matches(entry, &terms);
        let favorites_only = self.files.mode == Mode::Tree && self.preferences.favorites_only;
        if let Some(similar) = self.index.similar() {
            similar
                .iter()
                .filter(|path| !favorites_only || self.preferences.favorites.contains(path))
                .filter_map(|path| {
                    self.library
                        .binary_search_by(|entry| entry.path.cmp(path))
                        .ok()
                        .map(|i| &self.library[i])
                })
                .filter(matches)
                .collect()
        } else if favorites_only {
            self.preferences
                .favorites
                .iter()
                .filter_map(|path| {
                    let index = self
                        .library
                        .binary_search_by(|entry| entry.path.cmp(path))
                        .ok()?;
                    self.library.get(index)
                })
                .filter(matches)
                .collect()
        } else {
            self.library
                .iter()
                .filter(|entry| entry.playable())
                .filter(matches)
                .collect()
        }
    }

    fn show_sample_details(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        selected_track: Option<TrackId>,
        start_beat: f64,
        path: PathBuf,
    ) {
        let tr = &Translation::shared(ui.ctx());
        let display_path = kit_samples::Sound::find(&path)
            .and_then(kit_samples::Sound::path)
            .unwrap_or(&path);
        let name = display_path.file_name().unwrap_or_default();
        self.sample_player
            .show_name(ui, &name.to_string_lossy())
            .on_hover_text(display_path.display().to_string());
        self.dirty |= self.sample_player.show(
            ui,
            &mut self.preferences.sample_player,
            (self.preferences.show_waveform != Some(false))
                .then_some(&mut self.preferences.preset_preview.spectrum),
        );
        ui.horizontal_wrapped(|ui| {
            if mosaic::supported(&path) {
                if ui
                    .add(theme::primary_button(tr.text("Open in Mosaic…")))
                    .clicked()
                {
                    mosaic::Instrument::new(&path, session.stamp()).queue(ui.ctx());
                }
            } else if is_midi(&path) {
                if ui
                    .add(theme::primary_button(tr.text("Add MIDI track")))
                    .clicked()
                {
                    self.midi_open = Some(path.clone());
                }
            } else {
                let destination = Self::destination(session, selected_track, start_beat);
                let label = match destination.target {
                    AudioImportTarget::NewArrangementTrack { .. } => tr.text("Add audio track"),
                    _ => tr.text("Add to track"),
                };
                if ui.add(theme::primary_button(label)).clicked() {
                    self.insert_sample(ui.ctx(), path.clone(), destination);
                }
            }
            let position = self
                .preferences
                .favorites
                .iter()
                .position(|favorite| favorite == &path);
            if ui
                .add_enabled(
                    path.to_str().is_some(),
                    theme::quiet_button(if position.is_some() {
                        tr.text("Unfavorite")
                    } else {
                        tr.text("Favorite")
                    }),
                )
                .clicked()
            {
                if let Some(position) = position {
                    self.preferences.favorites.remove(position);
                } else {
                    self.preferences.favorites.push(path.clone());
                }
                self.dirty = true;
            }
        });
        if path.to_str().is_some() {
            ui.horizontal_wrapped(|ui| {
                if let Some(tags) = self.preferences.tags.get_mut(&path) {
                    tags.retain(|tag| {
                        let remove = ui
                            .small_button(format!("{tag} ×"))
                            .on_hover_text(tr.text("Remove tag"))
                            .clicked();
                        self.dirty |= remove;
                        !remove
                    });
                    if tags.is_empty() {
                        self.preferences.tags.remove(&path);
                    }
                }
                let response = crate::theme::text_edit(
                    ui,
                    egui::TextEdit::singleline(&mut self.tag_input)
                        .hint_text(tr.text("Tag"))
                        .desired_width(70.0)
                        .char_limit(48),
                );
                let enter =
                    response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
                if ui.small_button(tr.text("Add tag")).clicked() || enter {
                    let tag = self.tag_input.trim();
                    if !tag.is_empty() {
                        let tags = self.preferences.tags.entry(path.clone()).or_default();
                        let query = normalize(tag);
                        if !tags.iter().any(|saved| normalize(saved) == query) {
                            tags.push(tag.to_owned());
                            self.dirty = true;
                        }
                    }
                    self.tag_input.clear();
                }
            });
        }
        if let Some(facts) = self.index.facts(&path) {
            let facts = sample_label(facts, tr);
            if !facts.is_empty() {
                ui.label(theme::secondary(facts.trim_start_matches(" · ")));
            }
        }
    }

    fn show_settings(&mut self, ui: &mut Ui) {
        let tr = &Translation::shared(ui.ctx());
        self.show_folder_settings(ui, false);
        ui.separator();
        let mut waveform = self.preferences.show_waveform != Some(false);
        if ui
            .checkbox(&mut waveform, tr.text("Show waveform previews"))
            .changed()
        {
            self.preferences.show_waveform = Some(waveform);
            self.dirty = true;
        }
        self.dirty |= sample_drop_options(
            ui,
            &mut self.preferences.warp_loops,
            &mut self.preferences.match_key,
        );
        ui.label(theme::secondary(tr.text("Formats  WAV, AIFF, FLAC, MP3")));
        if !self.preferences.recent.is_empty() {
            ui.separator();
            ui.label(theme::strong(tr.text("Recent imports"), 15.0));
            egui::ScrollArea::vertical()
                .id_salt("browser-recent-imports")
                .show(ui, |ui| {
                    for path in &self.preferences.recent {
                        ui.add(
                            egui::Label::new(
                                path.file_name().unwrap_or_default().to_string_lossy(),
                            )
                            .truncate(),
                        )
                        .on_hover_text(path.display().to_string());
                    }
                });
        }
    }

    fn destination(session: &ProjectSession, track: Option<TrackId>, beat: f64) -> Destination {
        let target = if let Some(track) = track.filter(|track| audio_track(session, *track)) {
            AudioImportTarget::Arrangement { track, beat }
        } else {
            AudioImportTarget::NewArrangementTrack { beat }
        };
        Destination {
            stamp: session.stamp(),
            target,
        }
    }

    fn settings_path(&self) -> Option<PathBuf> {
        self.state_root
            .as_ref()
            .map(|root| root.join("settings.json"))
    }

    fn staging_root(&mut self) -> Result<PathBuf, String> {
        if let Some(root) = &self.state_root {
            let staging = root.join("audio-cache");
            fs::create_dir_all(&staging).map_err(|error| error.to_string())?;
            Ok(staging)
        } else {
            if self.ephemeral.is_none() {
                self.ephemeral = Some(tempfile::tempdir().map_err(|error| error.to_string())?);
            }
            Ok(self
                .ephemeral
                .as_ref()
                .expect("staging directory")
                .path()
                .to_owned())
        }
    }

    fn show_preset_preview(&mut self, ui: &mut Ui, generation: u64, blocked: bool) -> (bool, bool) {
        let tr = &Translation::shared(ui.ctx());
        let space = self.preview_row_focused(ui.ctx())
            && !blocked
            && ui.input_mut(audition::rows::take_space);
        let current = self
            .preset_preview
            .current
            .as_ref()
            .and_then(|item| item.as_ref().ok());
        let active = self
            .audition
            .as_ref()
            .filter(|task| task.generation == generation && current == Some(&task.plan));
        let playing = active.is_some();
        let displayed = current
            .and_then(|plan| active.or_else(|| self.preset_preview.cached(plan, generation)));
        if let Some(plan) = current {
            plan.show_info(ui, displayed);
        }
        let mut source_changed = false;
        let sample_name = current
            .filter(|plan| plan.preview.effect_kind().is_some())
            .and(self.preset_preview.sample.as_ref())
            .filter(|path| self.can_preview_effect_sample(path))
            .map(|path| audition::SampleInput::new(path.clone()).name());
        let preferences = &mut self.preferences.preset_preview;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 4.;
            ui.spacing_mut().button_padding.x = 4.;
            let (action, label) = if playing {
                (tr.text("Stop"), tr.text("Stop preview"))
            } else {
                (tr.text("Play"), tr.text("Play preview"))
            };
            let button = ui.add_enabled(
                !blocked && (playing || current.is_some()),
                theme::quiet_button(if ui.available_width() < 180. {
                    action
                } else {
                    label
                }),
            );
            button.widget_info(|| {
                egui::WidgetInfo::labeled(egui::WidgetType::Button, button.enabled(), label)
            });
            if crate::workspace_ui::project_focus(ui, button).clicked() || space {
                if playing {
                    self.requests.push(Request::StopAudition);
                } else if let Some(plan) = current {
                    self.requests
                        .push(Request::DeviceAudition(generation, plan.clone(), 0.0));
                }
            }
            let fit = sample_player::Fit::new(ui, "", "", true);
            self.dirty |= sample_player::auto_button(
                ui,
                &mut preferences.auto,
                tr.text("Play when selecting a preset"),
                fit,
            );
            self.dirty |= self.preferences.sample_player.controls(
                ui,
                active.and_then(Audition::voice),
                Some(&mut preferences.spectrum),
                fit,
            );
            if let Some(plan) = current.filter(|plan| plan.preview.effect_kind().is_some()) {
                let demo = preferences.demo;
                let choices = audition::Demo::CHOICES
                    .into_iter()
                    .filter(|choice| *choice != audition::Demo::Sample || sample_name.is_some())
                    .collect::<Vec<_>>();
                let menu = egui::ComboBox::from_id_salt("preset-preview-demo")
                    .selected_text(tr.format("Demo input · {0}", &[tr.text(plan.demo.label())]))
                    .width(120.0)
                    .show_ui(ui, |ui| {
                        for choice in &choices {
                            let name = if *choice == audition::Demo::Sample {
                                tr.format(
                                    "Files sample · {0}",
                                    &[sample_name.as_deref().unwrap_or("")],
                                )
                            } else {
                                tr.text(choice.label()).to_owned()
                            };
                            ui.selectable_value(&mut preferences.demo, *choice, name);
                        }
                    });
                if menu.response.hovered() {
                    let wheel = ui.input(|input| input.raw_scroll_delta.y);
                    if wheel != 0.0
                        && let Some(index) = choices.iter().position(|choice| *choice == demo)
                    {
                        let delta = if wheel > 0.0 { -1 } else { 1 };
                        let index =
                            (index as isize + delta).rem_euclid(choices.len() as isize) as usize;
                        preferences.demo = choices[index];
                    }
                }
                source_changed = demo != preferences.demo;
                self.dirty |= source_changed;
            }
        });
        if let Some(Err(reason)) = &self.preset_preview.current {
            ui.label(theme::secondary(tr.text(reason)));
        }
        if let Some(plan) = current
            && let Some(audition) = displayed
        {
            ui.add_enabled_ui(!blocked, |ui| {
                if let Some(fraction) = audition.graph(ui, preferences.spectrum) {
                    self.requests
                        .push(Request::DeviceAudition(generation, plan.clone(), fraction));
                }
            });
        }
        (source_changed, playing)
    }

    fn select_preview_row(
        &mut self,
        ui: &Ui,
        rows: audition::rows::Rows,
        generation: u64,
        restart: bool,
    ) {
        self.preset_preview.last_click = rows.click;
        let movement = rows.movement(ui);
        let selected = rows
            .manual
            .or(if movement.is_some() {
                self.preset_preview.selected
            } else {
                rows.selection
            })
            .or(self.preset_preview.selected);
        let mut index = selected.and_then(|id| rows.items.iter().position(|(row, _)| *row == id));
        if let Some(step) = movement
            && let Some(now) = index
        {
            index = Some(now.saturating_add_signed(step).min(rows.items.len() - 1));
            let id = rows.items[index.expect("preview row index")].0;
            self.preset_preview.scroll = Some(id);
            ui.memory_mut(|memory| memory.request_focus(id));
        }
        self.preset_preview.selected = index.map(|index| rows.items[index].0);
        let plan = |item: &audition::rows::Item| {
            item.preview(&self.preferences.presets).map(|preview| {
                let sample = if preview.effect_kind().is_some()
                    && self.preferences.preset_preview.demo == audition::Demo::Sample
                {
                    self.preset_preview
                        .sample
                        .as_ref()
                        .filter(|path| self.can_preview_effect_sample(path))
                        .map(|path| audition::SampleInput::new(path.clone()))
                } else {
                    None
                };
                audition::Plan::new(preview, self.preferences.preset_preview.demo, sample)
            })
        };
        let current = index.map(|index| plan(&rows.items[index].1));
        let next = index
            .and_then(|index| rows.items.get(index + 1))
            .and_then(|(_, item)| plan(item).ok());
        let changed = self.preset_preview.current != current;
        self.preset_preview.current = current;
        self.preset_preview.next = next;
        self.preset_preview.cancel_unrelated();
        if changed {
            self.requests
                .retain(|request| !matches!(request, Request::DeviceAudition(..)));
            if let Some(ready) = self.audition.take().and_then(|task| task.replay()) {
                self.preset_preview.remember(ready);
            }
            self.notice = None;
            ui.ctx().request_repaint();
        }
        if (rows.manual.is_some() || (changed && (restart || self.preferences.preset_preview.auto)))
            && let Some(Ok(plan)) = &self.preset_preview.current
        {
            self.requests
                .push(Request::DeviceAudition(generation, plan.clone(), 0.0));
        }
    }

    pub(crate) fn pump_previews(
        &mut self,
        ctx: &Context,
        playback: &mut crate::playback::Playback,
    ) {
        if self.tab == Tab::Files {
            self.sample_player
                .pump(ctx, &self.preferences.sample_player, playback);
        }
        let preferences = self.preferences.sample_player;
        let _ = self.pump_audition(ctx, |audition, ctx| {
            audition.pump(ctx, playback, &preferences)
        });
        if let Some(generation) = self.preset_preview.generation {
            self.preset_preview
                .warm(ctx, self.audition.as_ref(), generation);
        }
    }

    fn sync_preset_preview_generation(&mut self, generation: u64) {
        if self.preset_preview.generation == Some(generation) {
            return;
        }
        self.preset_preview.generation = Some(generation);
        self.preset_preview.reset_selection();
        if self.audition.take().is_some() {
            self.notice = None;
        }
    }

    fn pump_audition(
        &mut self,
        ctx: &Context,
        update: impl FnOnce(&mut Audition, &Context) -> Result<bool, String>,
    ) -> Result<(), String> {
        let Some(audition) = &mut self.audition else {
            return Ok(());
        };
        match update(audition, ctx) {
            Ok(true) => return Ok(()),
            Ok(false) => self.notice = None,
            Err(error) => self.notice = Some(Err(error)),
        }
        if let Some(ready) = self.audition.take().and_then(|task| task.replay()) {
            self.preset_preview.remember(ready);
        }
        ctx.request_repaint();
        if let Some(Err(error)) = &self.notice {
            return Err(error.clone());
        }
        Ok(())
    }

    #[cfg(test)]
    fn pump_with_audition(
        &mut self,
        ctx: &Context,
        session: &mut ProjectSession,
        selected_track: Option<TrackId>,
        start_beat: f64,
        update: impl FnOnce(&mut Audition, &Context) -> Result<bool, String>,
    ) -> Result<bool, String> {
        let changed = self.pump(ctx, session, selected_track, start_beat)?;
        self.pump_audition(ctx, update)?;
        Ok(changed)
    }

    /// Returns the name of the new preset and the sentence about parts that were left out.
    fn import_preset(&mut self, file: &Path) -> Result<(String, String), String> {
        let settings = self
            .settings_path()
            .filter(|_| self.mcp_preset_store_available())
            .ok_or("Saved preset storage is unavailable.")?;
        let mut folders: Vec<_> = self
            .samples_location()
            .map(Into::into)
            .into_iter()
            .collect();
        folders.extend(self.preferences.roots.iter().cloned());
        let imported = presets::Preset::import(file, &folders)?;
        let name = imported.preset.name().to_owned();
        let notice = imported.notice();
        self.preferences.presets.push(imported.preset);
        if let Err(error) = self.preferences.save(&settings) {
            self.preferences.presets.pop();
            return Err(error);
        }
        self.dirty = false;
        let left_out = notice
            .strip_prefix(&format!("Imported preset “{name}”."))
            .unwrap_or_default()
            .to_owned();
        Ok((name, left_out))
    }

    fn pump_preset_storage(&mut self, action: presets::StorageAction) -> Result<(), String> {
        let path = self
            .settings_path()
            .filter(|_| self.mcp_preset_store_available())
            .ok_or("Saved preset storage is unavailable.")?;
        if let Some((path, folder)) = action.reveal_target(&self.preferences, &path)? {
            if folder {
                crate::file_reveal::reveal_folder(&path)?;
            } else {
                crate::file_reveal::reveal(&path)?;
            }
            // Some file managers can only open the containing directory.
            self.notice = Some(Ok(path.display().to_string()));
            return Ok(());
        }
        let system = matches!(action, presets::StorageAction::SystemTrash(_));
        if self.system_trash.busy() {
            return Err("A System Trash operation is still in progress.".into());
        }
        let notice = action.move_preset(&mut self.preferences, &path)?;
        self.dirty = false;
        self.presets.clear_storage_selection();
        self.preset_preview.reset_selection();
        self.dismiss_device_audition();
        if system {
            // The recovery entry must be durable before handing off the actual file.
            let moved = self
                .preferences
                .preset_trash
                .last()
                .expect("preset just moved");
            self.preferences
                .revealable_path(&path)
                .and_then(|settings| self.system_trash.start_preset(&settings, moved))
                .map_err(|error| {
                    format!("Preset saved in Preset Trash. System Trash unavailable. {error}")
                })?;
        }
        self.notice = Some(Ok(notice));
        Ok(())
    }

    pub(crate) fn take_preset_usage(&mut self) -> Option<crate::palette::UserPresetId> {
        self.presets.take_usage()
    }

    pub(crate) fn take_factory_kit_track(&mut self) -> Option<TrackId> {
        self.factory_kits.take_revealed_track()
    }

    /// Names of the files indexed in the user's folders and packs, without the synthesized kits.
    #[cfg(test)]
    pub fn library_names(&self) -> Vec<String> {
        self.library
            .iter()
            .map(|entry| {
                entry
                    .path
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect()
    }

    /// Block until the requested factory kit is prepared. The next pump loads it.
    #[cfg(test)]
    pub(crate) fn wait_for_kit(&mut self) {
        self.factory_kits.wait_for_worker();
    }

    /// Add every requested file, however long its worker takes.
    #[cfg(test)]
    fn finish_import(&mut self, ctx: &Context, session: &mut ProjectSession, track: TrackId) {
        while !self.pump(ctx, session, Some(track), 0.).unwrap() {
            let running = &self.pending.as_ref().expect("a running audio import").job;
            while !running.is_finished() {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }

    pub(crate) fn pump(
        &mut self,
        ctx: &Context,
        session: &mut ProjectSession,
        selected_track: Option<TrackId>,
        start_beat: f64,
    ) -> Result<bool, String> {
        if let Some((result, refresh_projects)) = self.system_trash.poll(ctx) {
            self.notice = Some(result);
            if refresh_projects {
                self.refresh_projects();
            }
        }
        let generation = session.stamp().generation;
        self.sync_preset_preview_generation(generation);
        let (mut changed, preset_saved) =
            self.presets.pump(session, &mut self.preferences.presets)?;
        self.dirty |= preset_saved;
        if let Some(action) = self.presets.take_storage_action()
            && let Err(error) = self.pump_preset_storage(action)
        {
            self.notice = Some(Err(error.clone()));
            if !changed {
                return Err(error);
            }
        }
        // A browser kit either replaces an existing kit or appends a new instrument track.
        let next_track = crate::song::array(&session.document().manifest()["tracks"]).len();
        if self.factory_kits.pump(ctx, session)? {
            if let Some(added) = session.track_id(next_track) {
                self.remember_instrument_track(session.stamp(), added);
            }
            changed = true;
        }
        if changed {
            self.dismiss_device_audition();
        }
        let lost = (self.pending.as_ref()).filter(|pending| !pending.can_land(session));
        if lost.is_some_and(|pending| {
            pending.destination.stamp.generation == session.stamp().generation
        }) {
            let remaining = self
                .pending
                .as_mut()
                .map(|p| std::mem::take(&mut p.remaining));
            self.cancel_audio_import(ctx);
            if let Err(error) = self.prepare_next(session, remaining.unwrap_or_default()) {
                self.notice = Some(Err(error));
            }
        } else if lost.is_some() {
            self.pending = None;
            let message = "The project changed during audio import. Choose the destination again.";
            self.notice = Some(Err(message.into()));
            if self.requests.is_empty() && !changed {
                return Err(message.into());
            }
        }
        let import_was_pending = self.pending.is_some();
        for request in std::mem::take(&mut self.requests) {
            let tr = &Translation::shared(ctx);
            let result = match request {
                Request::ChooseFile { new_track } => {
                    let destination = if new_track {
                        Self::destination(session, None, 0.0)
                    } else {
                        Self::destination(session, selected_track, start_beat)
                    };
                    let mut dialog = crate::chooser::FileDialog::new()
                        .set_title(tr.text("Import audio"))
                        .add_filter(tr.text("WAV, AIFF, FLAC and MP3"), AUDIO_EXTENSIONS);
                    if let Some(folder) = self.audio_import_directory() {
                        dialog = dialog.set_directory(folder);
                    }
                    dialog.pick_file().map_or(Ok(()), |source| {
                        self.last_import_folder = source.parent().map(Path::to_path_buf);
                        self.prepare(session, source, false, Intent::Insert(destination))
                    })
                }
                Request::Relink => {
                    let picked = crate::chooser::FileDialog::new()
                        .set_title(tr.text("Relink missing sample"))
                        .add_filter("WAV", &["wav"])
                        .pick_file();
                    picked.map_or(Ok(()), |path| self.start_relink(session, path))
                }
                request @ (Request::ChooseFolder
                | Request::ChooseProjectsFolder
                | Request::UseDefaultSamplesFolder
                | Request::UseDefaultProjectsFolder
                | Request::Folder(_)) => self.folder_request(ctx, request),
                Request::StopAudition => {
                    self.stop_audition();
                    self.notice = None;
                    Ok(())
                }
                Request::DeviceAudition(requested, plan, fraction) if requested == generation => {
                    self.stop_sample_player();
                    self.audition = None;
                    let message = tr.format("Previewing {0}", &[&plan.preview.title()]);
                    self.preset_preview
                        .play(ctx, plan, generation)
                        .map(|mut audition| {
                            audition.start_fraction = fraction;
                            self.audition = Some(audition);
                            self.notice = Some(Ok(message));
                        })
                }
                Request::DeviceAudition(..) => Ok(()),
                Request::ImportPreset => crate::chooser::FileDialog::new()
                    .set_title(tr.text("Import preset"))
                    .add_filter(tr.text("Preset"), &["notapreset"])
                    .pick_file()
                    .map_or(Ok(()), |file| {
                        let (name, left_out) = self.import_preset(&file)?;
                        self.notice =
                            Some(Ok(tr.format("Imported preset “{0}”.", &[&name]) + &left_out));
                        Ok(())
                    }),
                Request::SavedDevice(action) => {
                    let message = match action {
                        devices::SavedAction::Import => crate::chooser::FileDialog::new()
                            .set_title(tr.text("Import custom device"))
                            .add_filter(tr.text("Custom device"), &["notadevice"])
                            .pick_file()
                            .map(|path| {
                                self.saved_devices
                                    .import(&path)
                                    .map(|()| "Custom device imported.")
                            }),
                        devices::SavedAction::Export(entry, path) => Some(
                            self.saved_devices
                                .export(&path, &entry)
                                .map(|()| "Saved device exported."),
                        ),
                        devices::SavedAction::ConfirmTrash(entry) => {
                            self.devices.confirm_trash(entry);
                            ctx.request_repaint();
                            None
                        }
                        devices::SavedAction::Trash(entry) => Some(
                            self.saved_devices
                                .move_to_trash(&entry)
                                .map(|()| "Saved device moved to Library Trash."),
                        ),
                        devices::SavedAction::SystemTrash(entry) => Some(
                            self.saved_devices
                                .move_to_system_trash(&entry)
                                .map(|()| "Saved device moved to System Trash. Restore there first, then restore from Library Trash."),
                        ),
                        devices::SavedAction::OpenTrash(from) => {
                            Some(self.saved_devices.trash_page(from.as_deref()).map(|page| {
                                self.devices.open_trash(page);
                                ctx.request_repaint();
                                "Library Trash opened."
                            }))
                        }
                        devices::SavedAction::Restore(entry) => Some(
                            self.saved_devices
                                .restore_from_trash(&entry)
                                .map(|()| "Saved device restored."),
                        ),
                        devices::SavedAction::LibraryPage(from) => Some(
                            self.saved_devices
                                .show_recovery_page(from.as_deref())
                                .map(|()| {
                                    ctx.request_repaint();
                                    "Device library page loaded."
                                }),
                        ),
                        devices::SavedAction::Refresh => Some(
                            self.saved_devices
                                .refresh()
                                .map(|()| "Device library refreshed."),
                        ),
                    };
                    match message {
                        Some(Ok(status)) => {
                            self.notice = Some(Ok(status.into()));
                            Ok(())
                        }
                        Some(Err(error)) => Err(error),
                        None => Ok(()),
                    }
                }
                Request::Refresh => {
                    self.notice = None;
                    self.devices.packs.rescan();
                    self.check_existing_folders();
                    if self.selected.as_deref().is_some_and(|path| {
                        kit_samples::Sound::find(path).is_none()
                            && (supported(path) || is_midi(path) || mosaic::supported(path))
                            && (!self.in_approved_folder(path)
                                || sample_index::signature(path).is_none())
                    }) {
                        self.select_sample(None);
                    } else {
                        self.reload_sample(false);
                    }
                    for root in self.roots().cloned().collect::<Vec<_>>() {
                        self.scan_folder(ctx, root);
                    }
                    Ok(())
                }
                Request::RevealFile(path) => {
                    if let Some(folder) = kit_samples::published_folder(&path) {
                        crate::file_reveal::reveal_folder(folder)
                    } else if let Some(file) =
                        kit_samples::Sound::find(&path).and_then(kit_samples::Sound::path)
                    {
                        crate::file_reveal::reveal(file)
                    } else if self.files.listed_file(&path)
                        || self.files.listed_other_file(&path)
                        || self.in_approved_folder(&path)
                            && (self.files.indexed_other_file(&path)
                                || self.library.iter().any(|entry| entry.path == path))
                    {
                        crate::file_reveal::reveal(&path)
                    } else {
                        Err("The file is no longer in an approved Browser folder.".to_owned())
                    }
                }
                Request::DropFiles(paths, destination) => {
                    self.prepare_dropped_files(session, paths, destination)
                }
                Request::Prepare {
                    source,
                    from_library,
                    intent,
                } => self.prepare(session, source, from_library, intent),
            };
            if let Err(error) = result {
                self.notice = Some(Err(error.clone()));
                return Err(error);
            }
        }

        let mut scans = Vec::new();
        let mut index_changed = false;
        for (root, receiver) in std::mem::take(&mut self.scans) {
            match receiver.try_recv() {
                Ok(Ok(Scan {
                    mut files,
                    other_files,
                    directories,
                    unreadable,
                })) => {
                    self.folders.unavailable.remove(&root);
                    index_changed = true;
                    self.scanned_directories.insert(root.clone(), directories);
                    self.library.retain(|entry| !entry.path.starts_with(&root));
                    self.library.append(&mut files);
                    self.files.replace_other_files(&root, other_files);
                    self.library.sort_by(|a, b| a.path.cmp(&b.path));
                    self.library.dedup_by(|a, b| a.path == b.path);
                    if unreadable > 0 {
                        self.notice = Some(Err(Translation::shared(ctx).format(
                            "Could not read {0} entries in {1}",
                            &[&unreadable.to_string(), &root.display().to_string()],
                        )));
                    }
                }
                Ok(Err(error)) => {
                    self.files.replace_other_files(&root, BTreeMap::new());
                    if self.preferences.roots.contains(&root) {
                        self.folders.unavailable.insert(root);
                    }
                    self.notice = Some(Err(error));
                }
                Err(mpsc::TryRecvError::Empty) => scans.push((root, receiver)),
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.notice = Some(Err("Sample folder scan stopped.".into()))
                }
            }
        }
        self.scans = scans;
        if index_changed {
            // Another folder can finish scanning after a row's context menu was used.
            // Only the current scan can authorize retaining the query.
            let anchor = self
                .index
                .similar_anchor()
                .filter(|path| {
                    self.in_approved_folder(path)
                        && self
                            .library
                            .binary_search_by(|entry| entry.path.as_path().cmp(path))
                            .is_ok()
                })
                .map(Path::to_owned);
            self.rebuild_files();
            if let Some(path) = anchor {
                self.index.find_similar(path);
            }
        }
        if let Some(path) = &self.pending_clip_location
            && !self.scans.iter().any(|(root, _)| path.starts_with(root))
        {
            let path = self.pending_clip_location.take().expect("pending Locate");
            if self.in_approved_folder(&path)
                && let Err(error) = self.locate_clip_file(path)
            {
                self.notice = Some(Err(error));
            }
        }
        if self.scans.is_empty() {
            self.index
                .pump(ctx, &self.library, self.state_root.as_deref());
        }

        if import_was_pending
            && self
                .pending
                .as_ref()
                .is_some_and(|pending| pending.job.is_finished())
        {
            let pending = self.pending.take().expect("finished import");
            let result = pending
                .job
                .join()
                .map_err(|_| "Audio import worker stopped.".to_owned())
                .and_then(|result| result)
                .and_then(|(staged, facts)| {
                    let project_key = session
                        .document()
                        .project_key()
                        .filter(|_| self.preferences.match_key)
                        .map(|key| (key.tonic(), key.is_minor()));
                    let (tempo, transpose) =
                        facts.adjustments(self.preferences.warp_loops != Some(false), project_key);
                    let clip_name = pending
                        .source
                        .file_stem()
                        .unwrap_or_default()
                        .to_string_lossy();
                    let (_, track) = session
                        .place_staged_audio(
                            session.stamp(),
                            pending.destination.target,
                            &staged,
                            pending.original_source.as_deref(),
                            ndms_session::AudioImportOptions {
                                name: Some(&clip_name),
                                warp_bpm: (tempo > 0.).then_some(tempo),
                                transpose,
                            },
                        )
                        .map_err(|error| format!("Could not insert audio: {error}"))?;
                    let created_track = matches!(
                        pending.destination.target,
                        AudioImportTarget::NewArrangementTrack { .. }
                    )
                    .then_some(track);
                    let name = clip_name;
                    changed = true;
                    let recent = pending.original_source.as_ref().unwrap_or(&pending.source);
                    if let Some(path) = recent.to_str() {
                        self.preferences
                            .remember_import(path, self.state_root.as_deref());
                        self.dirty = true;
                    }
                    if let AudioImportTarget::Session { scene, .. } = pending.destination.target {
                        self.imported_clip = session
                            .session_clip_id(track, scene)
                            .map(|clip| ImportedClip::Session(track, scene, clip));
                    } else if let Some(index) = session.track_index(track)
                        && let Some(clips) =
                            session.document().manifest()["tracks"][index]["audioClips"].as_array()
                        && let Some(data) = clips.last()
                        && let Some(clip) =
                            session.clip_id(track, ndms_session::ClipKind::Audio, clips.len() - 1)
                    {
                        self.imported_clip =
                            Some(ImportedClip::Arrangement(track, clips.len() - 1, clip));
                        if data["warpEnabled"] == 1
                            || data["pitchSemitones"]
                                .as_i64()
                                .is_some_and(|pitch| pitch != 0)
                        {
                            self.committed_audio_imports.push(CommittedAudioImport {
                                generation: session.stamp().generation,
                                clip,
                                created_track,
                                name: name.into_owned(),
                            });
                            return Ok(());
                        }
                    }
                    self.notice = Some(Ok(Translation::shared(ctx).format("Added {0}", &[&name])));
                    Ok(())
                });
            let next = self.prepare_next(session, pending.remaining);
            if let Err(error) = result.and(next) {
                ctx.request_repaint();
                self.notice = Some(Err(error.clone()));
                return Err(error);
            }
        }
        if self.relink.as_ref().is_some_and(|job| job.is_finished()) {
            let result = self
                .relink
                .take()
                .expect("completed relink")
                .join()
                .map_err(|_| "Sample relink stopped.".to_owned())
                .and_then(|outcome| outcome.map_err(|e| e.to_string()))
                .and_then(|(preview, count)| {
                    session.commit_preview(preview).map_err(|e| e.to_string())?;
                    changed = true;
                    Ok(format!("Restored {count} sample reference(s)."))
                });
            self.notice = Some(result.clone());
            if let Err(error) = result
                && !changed
            {
                return Err(error);
            }
        }
        if self.pending.is_some() || self.relink.is_some() {
            ctx.request_repaint_after(Duration::from_millis(25));
        }
        if let Err(error) = self.save_changes()
            && !changed
        {
            return Err(error);
        }
        Ok(changed)
    }

    fn save_changes(&mut self) -> Result<(), String> {
        if std::mem::take(&mut self.dirty)
            && self.settings_error.is_none()
            && let Some(path) = self.settings_path()
            && let Err(error) = self.preferences.save(&path)
        {
            self.notice = Some(Err(error.clone()));
            return Err(error);
        }
        Ok(())
    }

    fn start_relink(&mut self, session: &ProjectSession, path: PathBuf) -> Result<(), String> {
        if self.relink.is_some() {
            return Err("Already checking a replacement WAV.".into());
        }
        let relink = session.prepare_sample_relink();
        let worker = std::thread::Builder::new()
            .name("ndms-relink".into())
            .spawn(move || relink(fs::File::open(path)?))
            .map_err(|error| error.to_string())?;
        self.relink = Some(worker);
        self.notice = Some(Ok("Checking WAV content…".into()));
        Ok(())
    }

    fn scan_folder(&mut self, ctx: &Context, root: PathBuf) {
        self.scans.retain(|(pending, _)| pending != &root);
        let (send, receive) = mpsc::channel();
        let path = root.clone();
        let ctx = ctx.clone();
        self.scans.push((root, receive));
        std::thread::spawn(move || {
            let result =
                scan(&path).map_err(|error| format!("Could not scan {}: {error}", path.display()));
            if send.send(result).is_ok() {
                ctx.request_repaint();
            }
        });
    }

    // Each file owns its preview and undo step. Only start the next decoder after
    // the previous file settles, so it sees the revision produced by that edit.
    fn prepare_dropped_files(
        &mut self,
        session: &ProjectSession,
        paths: Vec<PathBuf>,
        first: Destination,
    ) -> Result<(), String> {
        if first.stamp != session.stamp() {
            return Err("The project changed before import. Choose the destination again.".into());
        }
        // Each file after the first gets a track of its own.
        let others = Self::destination(session, None, first.target.beat());
        let destinations = std::iter::once(first).chain(std::iter::repeat(others));
        let files = paths.into_iter().zip(destinations);
        // Nota decodes them side by side (MainWindow.AudioImport.cs:43); here they take turns.
        if let Some(pending) = &mut self.pending {
            pending.remaining.extend(files);
            return Ok(());
        }
        self.prepare_next(session, files.collect())
    }

    /// Start the next waiting file that can be read. Edits to the song do not move its place.
    fn prepare_next(
        &mut self,
        session: &ProjectSession,
        mut files: VecDeque<(PathBuf, Destination)>,
    ) -> Result<(), String> {
        let mut outcome = Ok(());
        while let Some((source, mut destination)) = files.pop_front() {
            if destination.stamp.generation != session.stamp().generation {
                break;
            }
            destination.stamp = session.stamp();
            match self.prepare(session, source, false, Intent::Insert(destination)) {
                Ok(()) => {
                    let pending = self.pending.as_mut().expect("pending audio insert");
                    pending.remaining = files;
                    break;
                }
                Err(error) => outcome = Err(error),
            }
        }
        outcome
    }

    fn prepare(
        &mut self,
        session: &ProjectSession,
        source: PathBuf,
        from_library: bool,
        intent: Intent,
    ) -> Result<(), String> {
        if matches!(intent, Intent::Audition) && kit_samples::Sound::find(&source).is_some() {
            if self.tab == Tab::Files && self.selected.as_ref() == Some(&source) {
                self.sample_player.toggle();
            }
            return Ok(());
        }
        if !(supported(&source)
            || matches!(intent, Intent::Audition)
                && (is_midi(&source) || mosaic::supported(&source)))
        {
            return Err("Choose a WAV, AIFF, FLAC or MP3 file.".into());
        }
        let canonical = source
            .canonicalize()
            .map_err(|error| format!("Could not read the selected sample: {error}"))?;
        if from_library && (canonical != source || !self.can_read_browser_file(&source)) {
            return Err("The sample is outside its approved folder.".into());
        }
        let Intent::Insert(destination) = intent else {
            if self.tab == Tab::Files && self.selected.as_ref() == Some(&source) {
                self.sample_player.toggle();
            }
            return Ok(());
        };
        if destination.stamp != session.stamp() {
            return Err("The project changed before import. Choose the destination again.".into());
        }
        let beat = destination.target.beat();
        if !target_exists(session, destination.target) || !beat.is_finite() || beat < 0.0 {
            return Err("Choose an audio track and a valid position.".into());
        }
        if let Some(pending) = &mut self.pending {
            pending.remaining.push_back((source, destination));
            return Ok(());
        }
        let root = self.staging_root()?;
        let original_source =
            is_original_source(&canonical, Some(&root), self.state_root.as_deref())
                .then(|| canonical.clone());
        let progress = Arc::new(Mutex::new(ImportPreview::default()));
        let worker_progress = Arc::downgrade(&progress);
        let library_root = self
            .roots()
            .find(|root| canonical.starts_with(root))
            .cloned();
        let job = std::thread::Builder::new()
            .name("ndms-audio-import".into())
            .spawn(move || {
                let staged = import_progress::stage(
                    &canonical,
                    &root,
                    library_root.as_deref(),
                    worker_progress,
                )
                .map_err(|error| format!("Audio import failed: {error}"))?;
                let audio = StagedAudio::read(&root, &staged.wav_path)
                    .map_err(|error| format!("Could not insert audio: {error}"))?;
                Ok((audio, staged.facts))
            })
            .map_err(|error| format!("Could not prepare audio: {error}"))?;
        self.import_graph_notice = None;
        self.pending = Some(Pending {
            job,
            source,
            original_source,
            destination,
            progress,
            remaining: Default::default(),
        });
        Ok(())
    }
}

fn is_original_source(path: &Path, staging: Option<&Path>, state: Option<&Path>) -> bool {
    if path.to_str().is_none() {
        return false;
    }
    let is_private = [staging, state, Some(std::env::temp_dir().as_path())]
        .into_iter()
        .flatten()
        .filter_map(|root| root.canonicalize().ok())
        .any(|root| path.starts_with(root));
    let is_bundle_sample = path.parent().is_some_and(|parent| {
        parent
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case("samples"))
            && parent
                .parent()
                .and_then(Path::extension)
                .is_some_and(|ext| ext.eq_ignore_ascii_case("nota"))
    });
    !is_private && !is_bundle_sample
}

fn paint_rail_icon(ui: &Ui, response: &egui::Response, tab: Tab, active: bool) {
    let origin = response.rect.center() - vec2(7.0, 7.0);
    let stroke = Stroke::new(
        1.2,
        ui.style()
            .interact_selectable(response, active)
            .text_color(),
    );
    let path = |points: &[(f32, f32)]| {
        ui.painter().add(egui::Shape::line(
            points.iter().map(|&(x, y)| origin + vec2(x, y)).collect(),
            stroke,
        ));
    };
    let circle = |x, y, radius| {
        ui.painter()
            .circle_stroke(origin + vec2(x, y), radius, stroke);
    };
    match tab {
        Tab::Instruments => {
            path(&[(0., 2.), (14., 2.), (14., 12.), (0., 12.), (0., 2.)]);
            for x in [3.5, 7., 10.5] {
                path(&[(x, 2.), (x, 12.)]);
            }
            for x in [1.75, 5.25, 8.75, 12.25] {
                path(&[(x, 2.), (x, 6.)]);
            }
        }
        Tab::AudioEffects => {
            for (x, y) in [(2., 4.), (7., 9.), (12., 6.)] {
                path(&[(x, 0.), (x, 14.)]);
                path(&[(x - 2., y), (x + 2., y)]);
            }
        }
        Tab::MidiEffects => {
            path(&[(0., 11.), (0., 6.), (3., 6.), (3., 2.), (6., 2.), (6., 11.)]);
            path(&[
                (8., 11.),
                (8., 6.),
                (11., 6.),
                (11., 2.),
                (14., 2.),
                (14., 11.),
            ]);
        }
        Tab::Modular => {
            circle(2., 3., 2.);
            circle(12., 3., 2.);
            path(&[
                (2., 5.),
                (2., 8.),
                (4., 11.),
                (7., 12.),
                (10., 11.),
                (12., 8.),
                (12., 5.),
            ]);
        }
        Tab::Files => {
            path(&[
                (0., 12.),
                (0., 2.),
                (5., 2.),
                (7., 4.),
                (14., 4.),
                (14., 12.),
                (0., 12.),
            ]);
        }
        Tab::Presets => {
            path(&[
                (3., 1.),
                (11., 1.),
                (11., 13.),
                (7., 10.),
                (3., 13.),
                (3., 1.),
            ]);
        }
        Tab::Projects => {
            path(&[
                (2., 14.),
                (2., 0.),
                (9., 0.),
                (12., 3.),
                (12., 14.),
                (2., 14.),
            ]);
            path(&[(9., 0.), (9., 4.), (12., 4.)]);
            for y in [7., 10.] {
                path(&[(4., y), (10., y)]);
            }
        }
        Tab::Map => {
            circle(2.5, 11.5, 2.5);
            circle(11.5, 2.5, 2.5);
            path(&[(4.5, 9.5), (9.5, 4.5)]);
        }
        Tab::History => {
            circle(7., 7., 6.5);
            path(&[(7., 3.), (7., 7.), (10., 9.)]);
        }
        Tab::Settings => {
            circle(7., 7., 2.);
            path(&[
                (5., 1.),
                (9., 1.),
                (10., 3.),
                (13., 5.),
                (13., 9.),
                (10., 11.),
                (9., 13.),
                (5., 13.),
                (4., 11.),
                (1., 9.),
                (1., 5.),
                (4., 3.),
                (5., 1.),
            ]);
        }
        Tab::TrackInspector => {
            path(&[(0., 1.), (14., 1.), (14., 13.), (0., 13.), (0., 1.)]);
            path(&[(5., 1.), (5., 13.)]);
            for y in [5., 9.] {
                path(&[(7., y), (12., y)]);
            }
        }
    }
}

fn sample_drop_options(ui: &mut Ui, warp_loops: &mut Option<bool>, match_key: &mut bool) -> bool {
    let tr = &Translation::shared(ui.ctx());
    let mut warp = *warp_loops != Some(false);
    let warp_changed = ui
        .checkbox(&mut warp, tr.text("Warp loops to project tempo"))
        .changed();
    if warp_changed {
        *warp_loops = Some(warp);
    }
    warp_changed
        | ui.checkbox(match_key, tr.text("Transpose to project key"))
            .changed()
}

/// The type of a listed file.
fn file_extension(path: &Path) -> Option<String> {
    Some(path.extension()?.to_str()?.to_lowercase())
}

const FILE_METADATA_WIDTH: f32 = 98.0;

fn browser_file_path(path: &Path, kit: Option<kit_samples::Sound>) -> Option<&Path> {
    if kit_samples::is_folder(path) {
        return kit_samples::published_folder(path);
    }
    match kit {
        Some(sound) => sound.path(),
        None => Some(path),
    }
}

/// Tells whether the path was copied.
fn file_location_menu(
    ui: &mut Ui,
    path: &Path,
    reveal: bool,
    requested: &mut Option<PathBuf>,
) -> bool {
    let tr = &Translation::shared(ui.ctx());
    let Some(display_path) = browser_file_path(path, kit_samples::Sound::find(path)) else {
        return false;
    };
    if reveal && ui.button(results::show_in(tr)).clicked() {
        *requested = Some(path.to_owned());
        ui.close();
    }
    if let Some(path) = display_path.to_str()
        && ui.button(tr.text("Copy path")).clicked()
    {
        ui.ctx().copy_text(path.to_owned());
        ui.close();
        return true;
    }
    false
}

/// FileSize in BrowserView.cs:981-989.
pub(crate) fn file_size(tr: &Translation, bytes: u64) -> String {
    const K: f64 = 1024.0;
    let size = bytes as f64;
    let tenth = |n: f64| format!("{:.1}", (n * 10.0).round() / 10.0);
    let (unit, number) = if size < K {
        ("{0} B", bytes.to_string())
    } else if size < K * K {
        ("{0} KB", (size / K).round_ties_even().to_string())
    } else if size < 10.0 * K * K {
        ("{0} MB", tenth(size / (K * K)))
    } else if size < K * K * K {
        ("{0} MB", (size / (K * K)).round().to_string())
    } else {
        ("{0} GB", tenth(size / (K * K * K)))
    };
    tr.format(unit, &[&number])
}

fn file_metadata(tr: &Translation, path: &Path, bytes: u64) -> [(egui::RichText, f32); 2] {
    let extension = path.extension().and_then(|ext| ext.to_str()).unwrap_or("");
    [
        (theme::secondary(extension), 32.0),
        (theme::secondary(file_size(tr, bytes)), 66.0),
    ]
}

fn files_focus() -> egui::Id {
    egui::Id::new("sample-browser-list-focus")
}

fn next_row(
    rows: &[Row<'_>],
    current: Option<usize>,
    key: Option<KeyAction>,
    files: &Files,
) -> Option<usize> {
    if rows.is_empty() {
        return None;
    }
    match key? {
        KeyAction::PreviousRow => rows[..current.unwrap_or(rows.len())]
            .iter()
            .rposition(Row::selectable)
            .or(current),
        KeyAction::NextRow => {
            let start = current.map_or(0, |index| index + 1);
            rows[start..]
                .iter()
                .position(Row::selectable)
                .map(|offset| start + offset)
                .or(current)
        }
        KeyAction::Left if files.mode == Mode::Tree => {
            let index = current?;
            let row = &rows[index];
            if row.file.is_none() && files.expanded.contains(row.path) {
                return None;
            }
            rows[..index]
                .iter()
                .rposition(|parent| parent.depth < row.depth)
        }
        KeyAction::Right if files.mode == Mode::Tree => {
            let index = current?;
            rows.get(index + 1)
                .filter(|next| next.depth > rows[index].depth)
                .map(|_| index + 1)
        }
        _ => None,
    }
}

fn target_exists(session: &ProjectSession, target: AudioImportTarget) -> bool {
    match target {
        AudioImportTarget::Arrangement { track, .. } | AudioImportTarget::Session { track, .. } => {
            audio_track(session, track)
        }
        AudioImportTarget::NewArrangementTrack { .. } => true,
    }
}

fn audio_track(session: &ProjectSession, track: TrackId) -> bool {
    session.track_index(track).is_some_and(|index| {
        session.document().manifest()["tracks"][index]["type"]
            .as_i64()
            .unwrap_or(0)
            == 0
    })
}

fn sample_label(facts: ndms_import::SampleFacts, tr: &Translation) -> String {
    use ndms_import::SampleKind;
    use std::fmt::Write;
    let mut text = match facts.kind {
        SampleKind::Unknown => String::new(),
        SampleKind::OneShot => format!(" · {}", tr.text("One-shot")),
        SampleKind::Loop => format!(" · {}", tr.text("Loop")),
    };
    if facts.bpm > 0.0 {
        let _ = write!(text, " · {} BPM", facts.bpm);
    }
    if let Some(key) = facts.key {
        let _ = write!(text, " · {key}");
    }
    text
}

#[cfg(test)]
mod tests {
    mod track_tests;

    use super::*;
    use ndms_media::Audio;
    use ndms_project::ProjectDocument;
    use ndms_session::{Command, TrackKind};
    use std::time::Instant;

    #[test]
    fn shutdown_cancels_import_and_preview_without_modifying_the_song() {
        let temp = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        let mut app = crate::Desktop::empty(Some(temp.path()), vec![]);
        app.replace(ProjectDocument::new(), &ctx);
        let session = &app.workspace.as_ref().unwrap().session;
        let stamp = session.stamp();
        let source = temp.path().join("pulse.wav");
        let mut frames = vec![[0., 0.]; 96_000];
        frames[42] = [0.25, -0.25];
        Audio {
            sample_rate: 48_000,
            frames,
        }
        .write_wav(&source)
        .unwrap();
        let browser = &mut app.browser;
        browser
            .prepare(
                session,
                source.clone(),
                false,
                Intent::Insert(Destination {
                    stamp,
                    target: AudioImportTarget::NewArrangementTrack { beat: 0. },
                }),
            )
            .unwrap();
        browser.sample_player.select(Some(source.clone()), false);
        browser
            .sample_player
            .pump(&ctx, &Default::default(), &mut app.playback);
        let preview =
            audition::DevicePreview::builtin("Test", ndms_session::DeviceKind::Audio, 4).unwrap();
        let plan = audition::Plan::new(
            preview,
            audition::Demo::Sample,
            Some(audition::SampleInput::new(source.clone())),
        );
        browser.audition = Some(
            browser
                .preset_preview
                .play(&ctx, plan, stamp.generation)
                .unwrap(),
        );
        assert!(browser.importing_audio());
        app.request_transition(crate::Transition::Quit, &ctx);
        eframe::App::on_exit(&mut app, None);
        assert!(!app.browser.importing_audio());
        assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), stamp);
        assert_eq!(Audio::read(&source).unwrap().frames[42], [0.25, -0.25]);
        assert!(fs::read_dir(temp.path()).unwrap().all(|entry| {
            entry
                .unwrap()
                .path()
                .extension()
                .is_none_or(|ext| ext != "log")
        }));
    }

    #[test]
    fn mcp_preset_store_saves_supported_devices_without_replacing_names() {
        let temp = tempfile::tempdir().unwrap();
        let mut browser = BrowserState::default();
        browser.configure(Some(temp.path().to_owned()));
        let mut session = ProjectSession::new(ProjectDocument::new());
        session
            .apply(
                session.stamp(),
                &[Command::CreateTrack {
                    kind: TrackKind::Audio,
                    name: "Synthetic".into(),
                }],
            )
            .unwrap();
        let track = session.track_id(0).unwrap();
        let stamp = session.stamp();
        let request = ndms_mcp::PresetSave {
            track,
            kind: ndms_session::DeviceKind::Audio,
            index: 0,
            display_name: "Synthetic preset".into(),
        };
        assert_eq!(browser.mcp_save_preset(&session, &request, &[]), Ok(false));
        assert!(!browser.settings_path().unwrap().exists());
        session
            .apply(
                stamp,
                &[Command::InsertDevice {
                    track,
                    kind: request.kind,
                    builtin_kind: 4,
                    index: 0,
                }],
            )
            .unwrap();
        assert_eq!(browser.mcp_save_preset(&session, &request, &[]), Ok(true));
        let before = std::fs::read(browser.settings_path().unwrap()).unwrap();
        let mut reread = BrowserState::default();
        reread.configure(Some(temp.path().to_owned()));
        assert_eq!(reread.mcp_user_presets(), browser.mcp_user_presets());
        assert_eq!(reread.mcp_user_presets().len(), 1);
        let duplicate = ndms_mcp::PresetSave {
            display_name: "SYNTHETIC PRESET".into(),
            ..request
        };
        assert_eq!(
            reread.mcp_save_preset(&session, &duplicate, &[]),
            Err(ndms_mcp::HostRequestError::Denied)
        );
        assert_eq!(
            std::fs::read(browser.settings_path().unwrap()).unwrap(),
            before
        );
    }

    #[test]
    fn mcp_preset_store_only_saves_into_publishable_capacity() {
        let temp = tempfile::tempdir().unwrap();
        let mut browser = BrowserState::default();
        browser.configure(Some(temp.path().to_owned()));
        let mut session = ProjectSession::new(ProjectDocument::new());
        session
            .apply(
                session.stamp(),
                &[Command::CreateInstrumentTrack { kind: 9 }],
            )
            .unwrap();
        let mut request = ndms_mcp::PresetSave {
            track: session.track_id(0).unwrap(),
            kind: ndms_session::DeviceKind::Instrument,
            index: 0,
            display_name: "./Local only".into(),
        };
        browser.preferences.presets.push(
            serde_json::from_value(serde_json::json!({
                "name": request.display_name, "family": "Instrument", "kind": 9, "params": [],
            }))
            .unwrap(),
        );
        for index in 1..ndms_mcp::USER_PRESET_LIMIT {
            request.display_name = format!("Synthetic {index}");
            browser
                .preferences
                .presets
                .push(presets::Preset::mcp_capture(&session, &request, &[]).unwrap());
        }
        request.display_name = "Last publishable preset".into();
        assert_eq!(browser.mcp_save_preset(&session, &request, &[]), Ok(true));
        let published = browser.mcp_user_presets();
        assert_eq!(published.len(), ndms_mcp::USER_PRESET_LIMIT);
        assert_eq!(
            published.last(),
            presets::Preset::mcp_capture(&session, &request, &[])
                .unwrap()
                .mcp_publication()
                .as_ref()
        );
        let path = browser.settings_path().unwrap();
        let saved = std::fs::read(&path).unwrap();
        request.display_name = "Over capacity".into();
        assert_eq!(
            browser.mcp_save_preset(&session, &request, &[]),
            Err(ndms_mcp::HostRequestError::PresetLibraryFull)
        );
        assert_eq!(
            browser.preferences.presets.len(),
            ndms_mcp::USER_PRESET_LIMIT + 1
        );
        assert_eq!(std::fs::read(&path).unwrap(), saved);

        let trashed = browser.preferences.presets.pop().unwrap();
        browser.preferences.preset_trash.push(trashed);
        browser.preferences.save(&path).unwrap();
        assert_eq!(
            browser.mcp_user_presets().len(),
            ndms_mcp::USER_PRESET_LIMIT - 1
        );
        let saved = std::fs::read(&path).unwrap();
        assert_eq!(
            browser.mcp_save_preset(&session, &request, &[]),
            Err(ndms_mcp::HostRequestError::PresetLibraryFull)
        );
        assert_eq!(std::fs::read(path).unwrap(), saved);
    }

    #[test]
    fn installed_packs_are_scanned_and_withdrawn_without_becoming_user_folders() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let source = root.join("素材.wav");
        Audio {
            sample_rate: 48_000,
            frames: vec![[0.25; 2]],
        }
        .write_wav(&source)
        .unwrap();
        let ctx = Context::default();
        let mut session = ProjectSession::new(ProjectDocument::new());
        let mut browser = BrowserState::default();
        browser.set_pack_roots(&ctx, vec![root.clone(), root.clone()]);
        assert_eq!(browser.scans.len(), 1);
        let deadline = Instant::now() + Duration::from_secs(5);
        while !browser.scans.is_empty() {
            browser.pump(&ctx, &mut session, None, 0.0).unwrap();
            assert!(Instant::now() < deadline, "sample pack scan timed out");
            std::thread::yield_now();
        }
        assert_eq!(browser.library[0].path, source);
        assert!(browser.preferences.roots.is_empty());
        browser.selected = Some(source.clone());
        browser.set_pack_roots(&ctx, vec![]);
        assert!(browser.library.is_empty());
        assert!(browser.selected.is_none());
        assert!(
            browser
                .prepare(&session, source, true, Intent::Audition)
                .is_err()
        );
        browser.approve_folder(&ctx, &root).unwrap();
        browser.set_pack_roots(&ctx, vec![root.clone()]);
        browser.set_pack_roots(&ctx, vec![]);
        assert_eq!(browser.preferences.roots, [root]);
    }

    #[test]
    fn drawer_tabs_stay_within_their_minimum_window_layout() {
        let ctx = Context::default();
        let mut fonts = egui::FontDefinitions::default();
        fonts.families.insert(
            egui::FontFamily::Name("display".into()),
            fonts.families[&egui::FontFamily::Proportional].clone(),
        );
        ctx.set_fonts(fonts);
        let mut browser = BrowserState::default();
        let session = ProjectSession::new(ProjectDocument::new());
        let path = PathBuf::from("samples/long japanese sound filename 素材.wav");
        browser
            .library
            .push(Entry::new(path.clone(), "Samples".into()));
        browser.selected = Some(path.clone());
        browser.preferences.tags.insert(
            path,
            ["acoustic", "recorded outside", "one shot", "rain", "field"]
                .map(str::to_owned)
                .to_vec(),
        );
        for tab in [Tab::Files, Tab::Presets, Tab::Settings] {
            browser.tab = tab;
            let screen = Rect::from_min_size(egui::Pos2::ZERO, vec2(280.0, 450.0));
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let available = ui.available_rect_before_wrap();
                        browser.show(ui, &session, None, 0.0);
                        assert!(available.expand(1.0).contains_rect(ui.min_rect()));
                    });
                },
            );
        }
    }

    #[test]
    #[ignore = "run explicitly in release mode to measure the P23 100 ms filter budget"]
    fn unicode_filter_p95_with_10_000_indexed_samples() {
        let mut browser = BrowserState::default();
        for i in 0..10_000 {
            let path = PathBuf::from(format!("素材/カフェ Cafe\u{301} {i:05}.wav"));
            browser.preferences.tags.insert(
                path.clone(),
                vec![format!("Group-{}", i % 10), "打楽器".into()],
            );
            browser.library.push(Entry::new(path, "素材".into()));
        }
        let queries = [
            ("ＣＡＦÉ", 10_000),
            ("カフェ ＧＲＯＵＰ－３", 1_000),
            ("素材 GROUP-7", 1_000),
            ("カフェ not-indexed", 0),
            (" ", 10_000),
        ];
        for _ in 0..3 {
            for (query, expected) in queries {
                browser.query = query.into();
                assert_eq!(browser.matching_samples().len(), expected);
            }
        }
        let mut samples = Vec::with_capacity(100);
        for (query, expected) in queries.into_iter().cycle().take(100) {
            browser.query = query.into();
            let start = Instant::now();
            let matches = std::hint::black_box(&browser).matching_samples();
            samples.push(start.elapsed());
            assert_eq!(matches.len(), expected, "{query}");
        }
        samples.sort_unstable();
        let p95 = samples[95 - 1];
        eprintln!(
            "10,000 indexed samples, 100 filters: p95={p95:?}, range={:?}–{:?}",
            samples[0], samples[99]
        );
        assert!(p95 <= Duration::from_millis(100));
    }

    #[test]
    fn restarted_browser_restores_matching_favorites_in_saved_order() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap().join("素材");
        fs::create_dir(&root).unwrap();
        let a = root.join("カフェ Cafe\u{301} A.wav");
        let b = root.join("カフェ Café B.wav");
        let untagged = root.join("カフェ Café C.wav");
        for path in [&a, &b, &untagged] {
            fs::write(path, []).unwrap();
        }

        let ctx = Context::default();
        let mut session = ProjectSession::new(ProjectDocument::new());
        let state = temp.path().join("ndms");
        let mut browser = BrowserState::default();
        browser.configure(Some(state.clone()));
        browser.approve_folder(&ctx, &root).unwrap();
        browser.preferences.favorites = vec![b.clone(), untagged, a.clone()];
        browser.preferences.favorites_only = true;
        browser
            .preferences
            .tags
            .insert(a.clone(), vec!["Drums".into()]);
        browser
            .preferences
            .tags
            .insert(b.clone(), vec!["ＤＲＵＭＳ".into()]);
        browser.pump(&ctx, &mut session, None, 0.0).unwrap();

        let mut reopened = BrowserState::default();
        reopened.configure(Some(state));
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            reopened.pump(&ctx, &mut session, None, 0.0).unwrap();
            if reopened.scans.is_empty() {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "timed out scanning saved folders"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        reopened.query = "カフェ CAFÉ drums".into();
        let paths: Vec<_> = reopened
            .matching_samples()
            .into_iter()
            .map(|entry| &entry.path)
            .collect();
        assert_eq!(paths, [&b, &a]);
    }

    #[test]
    fn relink_applies_only_to_the_session_that_requested_it() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("found.wav");
        let audio = Audio {
            sample_rate: 48_000,
            frames: vec![[0.5; 2]; 1234],
        };
        audio.write_wav(&path).unwrap();
        let info = ndms_project::PreparedAudioInfo::from_pcm(&audio, 2).unwrap();
        let reference = ndms_project::sample_reference(&info.digest);
        let mut manifest = ProjectDocument::new().manifest().clone();
        manifest["tracks"] = serde_json::json!([{"type":0,"audioClips":[{"sample":reference}]}]);
        let doc = ProjectDocument::new().with_manifest(manifest).unwrap();
        let mut session = ProjectSession::new(doc.clone());
        let ctx = Context::default();
        let mut browser = BrowserState::default();
        let finish = |browser: &mut BrowserState, session: &mut ProjectSession| {
            let start = Instant::now();
            while browser.relink.is_some() {
                assert!(start.elapsed() < Duration::from_secs(5));
                if browser.pump(&ctx, session, None, 0.)? {
                    return Ok::<_, String>(true);
                }
                std::thread::yield_now();
            }
            Ok(false)
        };
        browser.start_relink(&session, path.clone()).unwrap();
        assert!(finish(&mut browser, &mut session).unwrap());
        assert!(session.document().warnings().is_empty());
        session.undo(session.stamp()).unwrap();
        assert!(!session.document().warnings().is_empty());
        browser.start_relink(&session, path).unwrap();
        let mut replacement = ProjectSession::new(doc);
        assert!(finish(&mut browser, &mut replacement).is_err());
        assert!(!replacement.can_undo());
    }

    fn desktop_frame(
        ctx: &Context,
        desktop: &mut crate::Desktop,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1100.0, 650.0))),
                events,
                ..Default::default()
            },
            |ctx| {
                let mut actions = Vec::new();
                desktop.shortcuts(ctx, &mut actions);
                desktop.draw(ctx, &mut actions);
                for action in actions {
                    desktop.dispatch(action, ctx);
                }
            },
        )
    }

    /// Nota's DeviceChainView.cs:427-459 and BrowserView.cs:426-432 at ea4778c2.
    #[test]
    fn f0463_the_key_after_the_last_device_opens_the_effect_search() {
        let ctx = Context::default();
        theme::install_offscreen(&ctx, false);
        ctx.enable_accesskit();
        let mut manifest = ProjectDocument::new().manifest().clone();
        manifest["tracks"] = serde_json::json!([{"type":0,"devices":[{"builtinKind":4}]}]);
        let document = ProjectDocument::new().with_manifest(manifest).unwrap();
        let mut desktop = crate::Desktop::empty(None, Vec::new());
        let mut workspace = crate::Workspace::new(document, &ctx, false);
        let track = workspace.session.track_id(0).unwrap();
        workspace.arrangement.select(track);
        desktop.workspace = Some(workspace);
        desktop.devices_detail_visible = true;
        desktop.browser.devices.query = "filter".into();
        desktop_frame(&ctx, &mut desktop, vec![]);
        let output = desktop_frame(&ctx, &mut desktop, vec![]);
        let add = output
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes
            .into_iter()
            .find(|(_, node)| node.label() == Some("Add an audio effect"))
            .expect("the key after the last device")
            .0;
        assert!(!desktop.browser_visible);
        let click = egui::accesskit::ActionRequest {
            action: egui::accesskit::Action::Click,
            target: add,
            data: None,
        };
        desktop_frame(
            &ctx,
            &mut desktop,
            vec![egui::Event::AccessKitActionRequest(click)],
        );
        for _ in 0..3 {
            desktop_frame(&ctx, &mut desktop, vec![]);
        }
        assert!(desktop.browser_visible);
        assert_eq!(desktop.browser.tab, Tab::AudioEffects);
        // The old search is selected, so typing replaces it.
        desktop_frame(&ctx, &mut desktop, vec![egui::Event::Text("comp".into())]);
        assert_eq!(desktop.browser.devices.query, "comp");
    }

    fn label_position(output: &egui::FullOutput, label: &str) -> Option<egui::Pos2> {
        output.shapes.iter().find_map(|paint| match &paint.shape {
            egui::Shape::Text(text) if text.galley.text() == label => {
                Some(text.visual_bounding_rect().center())
            }
            _ => None,
        })
    }

    fn pointer_button(pos: egui::Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }

    fn click_label(ctx: &Context, desktop: &mut crate::Desktop, label: &str) {
        let output = desktop_frame(ctx, desktop, vec![]);
        let pos = label_position(&output, label).unwrap_or_else(|| panic!("Missing {label:?}"));
        desktop_frame(
            ctx,
            desktop,
            vec![egui::Event::PointerMoved(pos), pointer_button(pos, true)],
        );
        desktop_frame(ctx, desktop, vec![pointer_button(pos, false)]);
    }

    #[test]
    fn f1781_sizes_are_rounded_as_in_the_original_size_column() {
        const K: u64 = 1024;
        for (bytes, shown) in [
            (0, "0 B"),
            (K - 1, "1023 B"),
            (K, "1 KB"),
            (820 * K + 300, "820 KB"),
            (2 * K + K / 2, "2 KB"),
            (3 * K + K / 2, "4 KB"),
            (K * K, "1.0 MB"),
            (9 * K * K + K * K / 2, "9.5 MB"),
            (12 * K * K + 500 * K, "12 MB"),
            (12 * K * K + 512 * K, "13 MB"),
            (K * K * K, "1.0 GB"),
            (25 * K * K * K + 300 * K * K, "25.3 GB"),
        ] {
            assert_eq!(file_size(&Translation::default(), bytes), shown);
        }
    }

    #[test]
    fn f1781_browse_shows_extension_and_size_from_the_approved_scan() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        for (name, size) in [("Audio.WAV", 1536), ("Phrase.mid", 32), ("Notes.txt", 217)] {
            fs::write(root.join(name), vec![0; size]).unwrap();
        }
        let scan = library::scan(&root).unwrap();
        for entry in &scan.files {
            fs::remove_file(&entry.path).unwrap();
        }
        let ctx = Context::default();
        ctx.enable_accesskit();
        theme::install_offscreen(&ctx, false);
        let session = ProjectSession::new(ProjectDocument::new());
        let mut browser = BrowserState::default();
        browser.preferences.sample_player.auto = false;
        browser.preferences.roots.push(root.clone());
        browser.library = scan.files;
        browser.library.sort_by(|a, b| a.path.cmp(&b.path));
        browser.rebuild_files();
        browser.files.replace_other_files(&root, scan.other_files);
        browser.files.change_mode(Mode::Browse, Some(root));
        let draw = |browser: &mut BrowserState, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(280., 550.))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        browser.show_files(ui, &session, None, 0.);
                    });
                },
            )
        };
        let output = draw(&mut browser, vec![]);
        let nodes = &output
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes;
        assert!(nodes.iter().any(|(_, node)| {
            node.value() == Some("3") && node.description() == Some("Matching files and folders")
        }));
        assert!(
            nodes
                .iter()
                .any(|(_, node)| node.value() == Some("2 samples"))
        );
        for (name, size) in [("Audio.WAV", "2 KB"), ("Phrase.mid", "32 B")] {
            assert!(
                nodes.iter().any(|(_, node)| {
                    node.label() == Some(name)
                        && node.supports_action(egui::accesskit::Action::Click)
                        && node
                            .description()
                            .is_some_and(|details| details.contains(size))
                }),
                "missing accessible file {name}"
            );
        }
        for text in [
            "Audio.WAV",
            "WAV",
            "2 KB",
            "Phrase.mid",
            "mid",
            "32 B",
            "Notes.txt",
            "txt",
            "217 B",
        ] {
            assert!(
                label_position(&output, text).is_some(),
                "missing row label {text}"
            );
        }
        let click = |browser: &mut BrowserState, label| {
            let output = draw(browser, vec![]);
            let pos = label_position(&output, label).unwrap();
            draw(
                browser,
                vec![egui::Event::PointerMoved(pos), pointer_button(pos, true)],
            );
            draw(browser, vec![pointer_button(pos, false)]);
        };
        click(&mut browser, "217 B");
        assert!(browser.selected.is_none());
        click(&mut browser, "WAV");
        assert_eq!(
            browser.selected.as_deref().and_then(Path::file_name),
            Some("Audio.WAV".as_ref())
        );
        click(&mut browser, "32 B");
        assert_eq!(
            browser.selected.as_deref().and_then(Path::file_name),
            Some("Phrase.mid".as_ref())
        );
        let output = draw(&mut browser, vec![]);
        let pos = label_position(&output, "32 B").unwrap();
        let highlight = ctx.style().visuals.selection.bg_fill;
        assert!(output.shapes.iter().any(|paint| matches!(
            &paint.shape,
            egui::Shape::Rect(rect) if rect.fill == highlight && rect.rect.contains(pos)
        )));
    }

    #[test]
    fn f0932_clip_source_mark_tracks_active_selection_without_selecting_or_auditioning() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let arrangement = root.join("A.wav");
        let slot = root.join("B.wav");
        for path in [&arrangement, &slot] {
            fs::write(path, []).unwrap();
        }
        let document = ProjectDocument::new()
            .with_asset_roots(std::slice::from_ref(&root))
            .unwrap()
            .with_manifest(serde_json::json!({
                "formatVersion": 39, "sceneCount": 1,
                "tracks": [
                    {"type":0,"name":"Audio","audioClips":[
                        {"name":"Cut","sample":arrangement,"lengthFrames":48000}
                    ],"sessionSlots":[
                        {"scene":0,"name":"Take","audio":{"sample":slot,"lengthFrames":48000}}
                    ]},
                    {"type":1,"name":"MIDI","midiClips":[
                        {"name":"Phrase","startBeat":1,"lengthBeats":2}
                    ]}
                ]
            }))
            .unwrap();
        let ctx = Context::default();
        theme::install_offscreen(&ctx, false);
        ctx.enable_accesskit();
        let mut desktop = crate::Desktop::empty(None, Vec::new());
        desktop.workspace = Some(crate::Workspace::new(document, &ctx, false));
        desktop.browser_visible = true;
        desktop.browser.files.expanded.insert(root.clone());
        desktop.browser.preferences.roots.push(root);
        desktop.browser.preferences.sample_player.auto = true;
        desktop.browser.library.extend([
            Entry::new(arrangement, String::new()),
            Entry::new(slot, String::new()),
        ]);
        desktop.browser.rebuild_files();
        let marked = |desktop: &mut crate::Desktop| {
            desktop_frame(&ctx, desktop, vec![])
                .platform_output
                .accesskit_update
                .unwrap()
                .nodes
                .into_iter()
                .filter_map(|(_, node)| {
                    node.description()
                        .is_some_and(|text| text.starts_with("Source of the selected audio clip"))
                        .then(|| node.label().or(node.value()).unwrap().to_owned())
                })
                .collect::<Vec<_>>()
        };
        assert!(marked(&mut desktop).is_empty());

        click_label(&ctx, &mut desktop, "Cut");
        assert_eq!(marked(&mut desktop), ["A.wav"]);
        click_label(&ctx, &mut desktop, "Phrase");
        assert!(marked(&mut desktop).is_empty());

        desktop.view = crate::View::Session;
        let session = &desktop.workspace.as_ref().unwrap().session;
        desktop
            .studio
            .select_slot(session.stamp(), session.track_id(0).unwrap(), 0);
        assert_eq!(marked(&mut desktop), ["B.wav"]);
        assert!(desktop.browser.selected.is_none());
        assert!(desktop.browser.requests.is_empty());
        assert!(!desktop.playback.playing);
    }

    #[test]
    fn f0932_locate_dispatch_uses_a_granted_project_file_outside_sample_folders() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let path = root.join("Known.wav");
        fs::write(&path, []).unwrap();
        fs::write(root.join("Neighbor.wav"), []).unwrap();
        let document = ProjectDocument::new()
            .with_sample_file(&root, &path)
            .unwrap();
        let ctx = Context::default();
        theme::install_offscreen(&ctx, false);
        let mut desktop = crate::Desktop::empty(None, Vec::new());
        desktop.workspace = Some(crate::Workspace::new(document, &ctx, false));
        let stamp = desktop.workspace.as_ref().unwrap().session.stamp();
        let locate = |stamp| {
            crate::Action::LocateClip(
                stamp,
                crate::file_reveal::ClipLocation::Browser(path.to_str().unwrap().to_owned()),
            )
        };
        desktop.dispatch(
            locate(Stamp {
                revision: stamp.revision + 1,
                ..stamp
            }),
            &ctx,
        );
        assert!(!desktop.browser_visible);
        desktop.dispatch(locate(stamp), &ctx);
        assert!(desktop.browser_visible);
        let files = desktop_frame(&ctx, &mut desktop, vec![]);
        assert!(label_position(&files, "Known.wav").is_some());
        assert!(label_position(&files, "Neighbor.wav").is_none());
        assert!(desktop.browser.scans.is_empty());
        assert!(!desktop.browser.in_approved_folder(&path));

        desktop.browser.cancel_or_reset();
        let files = desktop_frame(&ctx, &mut desktop, vec![]);
        assert!(label_position(&files, "Known.wav").is_none());
    }

    #[test]
    fn f0932_locate_waits_for_the_latest_source_in_a_scanning_folder() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let folder = root.join("Samples");
        fs::create_dir(&folder).unwrap();
        let first = folder.join("First.wav");
        let latest = folder.join("Latest.wav");
        for path in [&first, &latest] {
            fs::write(path, []).unwrap();
        }

        let mut browser = BrowserState::default();
        browser.preferences.roots.push(root.clone());
        browser.rebuild_files();
        let (sender, receiver) = mpsc::channel();
        browser.scans.push((root.clone(), receiver));
        browser.locate_clip_file(first.clone()).unwrap();
        browser.locate_clip_file(latest.clone()).unwrap();
        assert!(browser.selected.is_none());
        sender
            .send(Ok(Scan {
                files: Vec::from([
                    Entry::new(first, String::new()),
                    Entry::new(latest.clone(), String::new()),
                ]),
                other_files: BTreeMap::new(),
                directories: vec![folder, root],
                unreadable: 0,
            }))
            .unwrap();

        let ctx = Context::default();
        let mut session = ProjectSession::new(ProjectDocument::new());
        browser.pump(&ctx, &mut session, None, 0.).unwrap();
        assert_eq!(browser.selected.as_ref(), Some(&latest));
        assert!(browser.files.mode == Mode::Tree);
        assert!(
            browser
                .files
                .tree_rows(&browser.library, None, None, |_| false)
                .iter()
                .any(|row| row.path == latest)
        );
    }

    #[test]
    fn f1839_files_menu_requests_reveal_for_the_selected_literal_file() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let drums = root.join("Drums");
        fs::create_dir(&drums).unwrap();
        let path = drums.join("Drum - (take).wav");
        fs::write(&path, []).unwrap();
        let ctx = Context::default();
        theme::install_offscreen(&ctx, false);
        let document = ProjectDocument::new()
            .with_sample_file(&root, &path)
            .unwrap();
        let mut desktop = crate::Desktop::empty(None, Vec::new());
        desktop.workspace = Some(crate::Workspace::new(document, &ctx, false));
        desktop
            .browser
            .scanned_directories
            .insert(root.clone(), vec![drums]);
        desktop.browser.preferences.roots.push(root);
        desktop
            .browser
            .library
            .push(Entry::new(path.clone(), String::new()));
        desktop.browser.rebuild_files();
        desktop.browser.query = "filters out the clip".to_owned();
        desktop.browser.preferences.sample_player.auto = true;

        let stamp = desktop.workspace.as_ref().unwrap().session.stamp();
        desktop.dispatch(
            crate::Action::LocateClip(
                stamp,
                crate::file_reveal::ClipLocation::Browser(path.to_str().unwrap().to_owned()),
            ),
            &ctx,
        );
        assert!(desktop.browser_visible);
        assert!(desktop.browser.files.mode == Mode::Tree);
        assert_eq!(desktop.browser.selected.as_ref(), Some(&path));
        let session = &desktop.workspace.as_ref().unwrap().session;
        let browser = &mut desktop.browser;
        let mut frame = |events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(720., 540.))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default()
                        .show(ctx, |ui| browser.show_files(ui, session, None, 0.));
                },
            )
        };
        let result = frame(vec![]);
        let row = label_position(&result, "Drum - (take).wav").expect("located file row");
        for pressed in [true, false] {
            frame(vec![
                egui::Event::PointerMoved(row),
                egui::Event::PointerButton {
                    pos: row,
                    button: egui::PointerButton::Secondary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ]);
        }
        let menu = frame(vec![]);
        // The kind stands apart at the right edge (BrowserView.cs 1677, 1687).
        assert!(label_position(&menu, "Sample").is_some());
        let label = format!("Show in {}", crate::file_reveal::manager_name());
        let reveal = label_position(&menu, &label).expect("show file menu action");
        frame(vec![
            egui::Event::PointerMoved(reveal),
            pointer_button(reveal, true),
        ]);
        frame(vec![pointer_button(reveal, false)]);
        assert!(
            matches!(browser.requests.as_slice(), [Request::RevealFile(file)] if *file == path)
        );
    }

    include!("browser/mosaic_tests.rs");
    include!("browser/multisample_tests.rs");

    #[test]
    fn factory_sound_drag_publishes_one_pad_as_audio_and_sampler_input() {
        let ctx = Context::default();
        theme::install_offscreen(&ctx, false);
        let mut desktop = crate::Desktop::empty(None, Vec::new());
        desktop.browser_visible = true;
        desktop.browser.preferences.sample_player.auto = false;
        desktop.browser.query = "volta kick".into();
        let document = ProjectDocument::new()
            .with_manifest(serde_json::json!({
                "formatVersion": 39,
                "tracks": [{"type": 0, "name": "Audio"}, {"type": 1, "name": "Sampler", "instrument": {"kind": 1}}]
            }))
            .unwrap();
        desktop.workspace = Some(crate::Workspace::new(document, &ctx, false));
        let session = &desktop.workspace.as_ref().unwrap().session;
        let audio = session.track_id(0).unwrap();
        let sampler = session.track_id(1).unwrap();
        let initial = session.stamp();
        let pad_drag = |desktop: &mut crate::Desktop| {
            let output = desktop_frame(&ctx, desktop, vec![]);
            assert!(label_position(&output, "Nota Kits").is_some());
            assert!(label_position(&output, "Volta").is_some());
            let pad = label_position(&output, "Kick.wav").expect("Volta's kick");
            desktop_frame(
                &ctx,
                desktop,
                vec![egui::Event::PointerMoved(pad), pointer_button(pad, true)],
            );
            desktop_frame(
                &ctx,
                desktop,
                vec![egui::Event::PointerMoved(pad + vec2(35.0, 0.0))],
            );
            let drag = egui::DragAndDrop::payload::<kit_samples::Drag>(&ctx)
                .expect("factory sound payload");
            assert_eq!(drag.sound.name(), "Kick");
            assert_eq!(drag.sound.note(), 36);
            assert_eq!(
                drag.stamp,
                desktop.workspace.as_ref().unwrap().session.stamp()
            );
        };
        let release = |target: &mut dyn FnMut(&Ui, Rect)| {
            let point = pos2(45.0, 45.0);
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1100.0, 650.0))),
                    events: vec![
                        egui::Event::PointerMoved(point),
                        pointer_button(point, false),
                    ],
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        target(ui, Rect::from_center_size(point, vec2(70., 70.)));
                    });
                },
            );
        };
        let finish = |desktop: &mut crate::Desktop| {
            let deadline = Instant::now() + Duration::from_secs(5);
            while desktop.card_job.is_some() {
                desktop.tick_card_job(&ctx);
                assert!(Instant::now() < deadline, "factory sample import timed out");
                std::thread::yield_now();
            }
        };

        pad_drag(&mut desktop);
        assert_eq!(desktop.workspace.as_ref().unwrap().session.stamp(), initial);
        let mut drop = None;
        release(&mut |ui, rect| drop = take_audio_drop(ui, rect).map(|(drop, _)| drop));
        desktop.dispatch(
            crate::Action::ImportAt {
                drop: drop.expect("sample lane drop"),
                stamp: initial,
                target: AudioImportTarget::Arrangement {
                    track: audio,
                    beat: 2.0,
                },
            },
            &ctx,
        );
        desktop.tick_card_job(&ctx);
        finish(&mut desktop);
        let session = &desktop.workspace.as_ref().unwrap().session;
        let clip = &session.document().manifest()["tracks"][0]["audioClips"][0];
        assert_eq!(clip["name"], "Kick");
        assert_eq!(clip["startBeat"], 2.0);
        assert!(clip["source"].is_null());
        let reference = clip["sample"].as_str().unwrap();
        let path = session.document().resolve_sample(reference).unwrap();
        let pcm = Audio::read(&path).unwrap();
        assert_eq!(pcm.sample_rate, 48_000);
        assert!(pcm.frames.iter().flatten().any(|value| value.abs() > 0.1));

        pad_drag(&mut desktop);
        release(&mut |ui, rect| {
            ClipSample::drop_on(
                ui,
                rect,
                PreparedSampleTarget::Instrument {
                    track: sampler,
                    kind: ndms_session::SampleInstrumentKind::Sampler,
                },
            )
        });
        desktop.tick_card_job(&ctx);
        finish(&mut desktop);
        let session = &mut desktop.workspace.as_mut().unwrap().session;
        let sample = session
            .sample_instrument_info(sampler, ndms_session::SampleInstrumentKind::Sampler)
            .unwrap()
            .expect("sampler has the dropped pad");
        assert_eq!(sample.root, 36);
        assert_eq!(sample.frames, pcm.frames.len());
        session.undo(session.stamp()).unwrap();
        assert!(
            session
                .sample_instrument_info(sampler, ndms_session::SampleInstrumentKind::Sampler)
                .unwrap()
                .is_none()
        );
        assert_eq!(
            session.document().manifest()["tracks"][0]["audioClips"][0]["name"],
            "Kick"
        );
        assert!(desktop.browser.preferences.roots.is_empty());
    }

    #[test]
    fn files_tree_browse_history_and_focused_keys() {
        let temp = tempfile::tempdir().unwrap();
        let temp = fs::canonicalize(temp.path()).unwrap();
        let root = temp.join("Collection");
        let drums = root.join("Drums");
        let empty = drums.join("Empty");
        fs::create_dir_all(&empty).unwrap();
        fs::write(root.join("Root.wav"), []).unwrap();
        let file = drums.join("Snare.wav");
        fs::write(&file, []).unwrap();
        let other = drums.join("Readme.txt");
        fs::write(&other, b"synthetic").unwrap();
        fs::write(drums.join(".Hidden.wav"), []).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&other, drums.join("Linked.txt")).unwrap();
        let second = temp.join("Second");
        fs::create_dir(&second).unwrap();
        let outside = temp.join("Outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("Forbidden.wav"), []).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, root.join("Linked")).unwrap();

        let ctx = Context::default();
        theme::install_offscreen(&ctx, false);
        let mut desktop = crate::Desktop::empty(None, Vec::new());
        desktop.browser_visible = true;
        desktop.show_mixer = true;
        desktop.show_inspector = false;
        desktop.workspace = Some(crate::Workspace::new(ProjectDocument::new(), &ctx, false));
        desktop.browser.approve_folder(&ctx, &root).unwrap();
        desktop.browser.approve_folder(&ctx, &second).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !desktop.browser.scans.is_empty() {
            desktop.poll_panels(&ctx);
            assert!(Instant::now() < deadline, "timed out scanning samples");
            std::thread::sleep(Duration::from_millis(1));
        }

        desktop.browser.preferences.favorites.push(other.clone());
        desktop.browser.preferences.favorites_only = true;
        desktop.browser.query = "readme".into();
        let output = desktop_frame(&ctx, &mut desktop, vec![]);
        assert!(label_position(&output, "Readme.txt").is_none());
        desktop.browser.query.clear();
        desktop.browser.preferences.favorites_only = false;

        let key = |key, modifiers| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        };
        let plain = egui::Modifiers::NONE;
        let command = egui::Modifiers {
            command: true,
            ctrl: !cfg!(target_os = "macos"),
            mac_cmd: cfg!(target_os = "macos"),
            ..plain
        };
        let output = desktop_frame(&ctx, &mut desktop, vec![]);
        assert!(label_position(&output, "Collection").is_some());
        assert!(label_position(&output, "Root.wav").is_none());
        click_label(&ctx, &mut desktop, "Collection");
        assert!(ctx.memory(|m| m.has_focus(files_focus())));
        desktop_frame(&ctx, &mut desktop, vec![]);
        desktop_frame(&ctx, &mut desktop, vec![key(egui::Key::ArrowRight, plain)]);
        let output = desktop_frame(&ctx, &mut desktop, vec![]);
        assert!(label_position(&output, "Drums").is_some());
        assert!(label_position(&output, "Root.wav").is_some());
        assert!(label_position(&output, "Snare.wav").is_none());
        assert!(label_position(&output, "Linked").is_none());

        click_label(&ctx, &mut desktop, "Drums");
        click_label(&ctx, &mut desktop, "Browse");
        let output = desktop_frame(&ctx, &mut desktop, vec![]);
        assert!(label_position(&output, "Snare.wav").is_some());
        assert!(label_position(&output, "Readme.txt").is_some());
        assert!(label_position(&output, "▸ Empty").is_some());
        assert!(label_position(&output, "txt").is_some());
        assert!(label_position(&output, "9 B").is_some());
        desktop.browser.query = "READme".into();
        let filtered = desktop_frame(&ctx, &mut desktop, vec![]);
        assert!(label_position(&filtered, "Readme.txt").is_some());
        assert!(label_position(&filtered, "Snare.wav").is_none());
        desktop.browser.query.clear();
        desktop_frame(&ctx, &mut desktop, vec![]);
        assert!(label_position(&output, ".Hidden.wav").is_none());
        assert!(label_position(&output, "Linked.txt").is_none());
        let pos = label_position(&output, "Readme.txt").unwrap();
        let secondary = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers: plain,
        };
        desktop_frame(
            &ctx,
            &mut desktop,
            vec![egui::Event::PointerMoved(pos), secondary(true)],
        );
        desktop_frame(&ctx, &mut desktop, vec![secondary(false)]);
        let menu = desktop_frame(&ctx, &mut desktop, vec![]);
        let reveal = format!("Show in {}", crate::file_reveal::manager_name());
        assert!(label_position(&menu, &reveal).is_some());
        assert!(label_position(&menu, "Show similar sounds").is_none());
        let copy = label_position(&menu, "Copy path").expect("listed file location");
        desktop_frame(
            &ctx,
            &mut desktop,
            vec![egui::Event::PointerMoved(copy), pointer_button(copy, true)],
        );
        let copied = desktop_frame(&ctx, &mut desktop, vec![pointer_button(copy, false)]);
        assert!(copied.platform_output.commands.iter().any(|command| matches!(command, egui::OutputCommand::CopyText(text) if text == other.to_str().unwrap())));
        desktop_frame(&ctx, &mut desktop, vec![egui::Event::PointerMoved(pos)]);
        assert!(!egui::Popup::is_any_open(&ctx));
        desktop_frame(&ctx, &mut desktop, vec![pointer_button(pos, true)]);
        let drag_pos = pos + vec2(24.0, 8.0);
        desktop_frame(
            &ctx,
            &mut desktop,
            vec![egui::Event::PointerMoved(drag_pos)],
        );
        assert!(egui::DragAndDrop::payload::<BrowserAudio>(&ctx).is_none());
        assert!(egui::DragAndDrop::payload::<BrowserMidi>(&ctx).is_none());
        desktop_frame(&ctx, &mut desktop, vec![pointer_button(drag_pos, false)]);
        click_label(&ctx, &mut desktop, "Readme.txt");
        assert!(desktop.browser.files_have_focus(&ctx));
        desktop_frame(&ctx, &mut desktop, vec![key(egui::Key::Enter, plain)]);
        desktop_frame(&ctx, &mut desktop, vec![key(egui::Key::Space, plain)]);
        assert!(desktop.browser.midi_open.is_none());
        assert!(desktop.browser.requests.iter().all(|request| {
            !matches!(request, Request::Prepare { .. } | Request::RevealFile(_))
        }));
        assert!(desktop.browser.selected.is_none());
        desktop_frame(&ctx, &mut desktop, vec![key(egui::Key::ArrowDown, plain)]);
        desktop_frame(&ctx, &mut desktop, vec![key(egui::Key::ArrowDown, plain)]);
        assert_eq!(desktop.browser.selected.as_deref(), Some(file.as_path()));
        assert!(label_position(&output, "Root.wav").is_none());
        click_label(&ctx, &mut desktop, "▸ Empty");
        let output = desktop_frame(&ctx, &mut desktop, vec![]);
        assert!(label_position(&output, "Snare.wav").is_none());
        assert_eq!(
            desktop.browser.files.location.as_deref(),
            Some(empty.as_path())
        );

        desktop_frame(
            &ctx,
            &mut desktop,
            vec![key(egui::Key::OpenBracket, command)],
        );
        assert_eq!(
            desktop.browser.files.location.as_deref(),
            Some(drums.as_path())
        );
        desktop_frame(
            &ctx,
            &mut desktop,
            vec![key(egui::Key::CloseBracket, command)],
        );
        assert_eq!(
            desktop.browser.files.location.as_deref(),
            Some(empty.as_path())
        );
        desktop_frame(&ctx, &mut desktop, vec![key(egui::Key::ArrowUp, command)]);
        assert_eq!(
            desktop.browser.files.location.as_deref(),
            Some(drums.as_path())
        );
        click_label(&ctx, &mut desktop, "Search files and tags");
        desktop_frame(&ctx, &mut desktop, vec![key(egui::Key::ArrowUp, command)]);
        assert_eq!(
            desktop.browser.files.location.as_deref(),
            Some(drums.as_path())
        );

        click_label(&ctx, &mut desktop, "Snare.wav");
        desktop_frame(&ctx, &mut desktop, vec![key(egui::Key::L, command)]);
        assert!(desktop.browser.files.edit_path.is_some());
        desktop_frame(
            &ctx,
            &mut desktop,
            vec![egui::Event::Paste(
                outside.join("missing").display().to_string(),
            )],
        );
        desktop_frame(&ctx, &mut desktop, vec![key(egui::Key::Enter, plain)]);
        assert_eq!(
            desktop.browser.files.location.as_deref(),
            Some(drums.as_path())
        );
        assert!(desktop.browser.files.edit_path.is_some());
        desktop_frame(&ctx, &mut desktop, vec![key(egui::Key::Escape, plain)]);
        assert!(desktop.browser.files.edit_path.is_none());

        desktop_frame(&ctx, &mut desktop, vec![key(egui::Key::L, command)]);
        desktop_frame(
            &ctx,
            &mut desktop,
            vec![egui::Event::Paste(file.display().to_string())],
        );
        desktop_frame(&ctx, &mut desktop, vec![key(egui::Key::Enter, plain)]);
        assert!(desktop.browser.files.edit_path.is_none());
        assert_eq!(desktop.browser.selected.as_deref(), Some(file.as_path()));
        assert!(
            desktop
                .browser
                .requests
                .iter()
                .all(|request| !matches!(request, Request::Prepare { .. }))
        );
        desktop_frame(&ctx, &mut desktop, vec![key(egui::Key::Space, plain)]);
        assert!(desktop.browser.requests.iter().any(|request| matches!(
            request,
            Request::Prepare { source, from_library: true, intent: Intent::Audition } if source == &file
        )));
        for _ in 0..2 {
            desktop_frame(&ctx, &mut desktop, vec![key(egui::Key::ArrowUp, command)]);
        }
        assert_eq!(desktop.browser.files.location.as_ref(), Some(&temp));
        let deadline = Instant::now() + Duration::from_secs(5);
        let roots = loop {
            let frame = desktop_frame(&ctx, &mut desktop, vec![]);
            if label_position(&frame, "▸ Outside").is_some() {
                break frame;
            }
            assert!(Instant::now() < deadline);
        };
        assert!(label_position(&roots, "▸ Collection").is_some());
        assert!(label_position(&roots, "▸ Second").is_some());
        assert!(!desktop.browser.in_approved_folder(&outside));
        assert!(label_position(&roots, "Forbidden.wav").is_none());
        assert!(label_position(&roots, "Readme.txt").is_none());
    }

    #[test]
    fn f0932_reopened_drop_can_locate_only_the_authorized_original() {
        const CHILD: &str = "NDMS_LOCATE_TEST_ROOT";
        // Give the subprocess its own cache directory, separate from the synthetic user file.
        let Some(parent) = std::env::var_os(CHILD) else {
            let parent = tempfile::tempdir().unwrap();
            let temp = tempfile::tempdir_in(parent.path()).unwrap();
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "browser::tests::f0932_reopened_drop_can_locate_only_the_authorized_original",
                ])
                .env(CHILD, parent.path())
                .env("TMPDIR", temp.path())
                .env("TEMP", temp.path())
                .env("TMP", temp.path())
                .output()
                .unwrap();
            let output = String::from_utf8_lossy(&result.stdout);
            assert!(
                result.status.success() && output.contains("1 passed"),
                "{output} {}",
                String::from_utf8_lossy(&result.stderr)
            );
            return;
        };
        let dir = tempfile::tempdir_in(parent).unwrap();
        let root = dir.path().canonicalize().unwrap();
        let source = root.join("Original.wav");
        let other = root.join("Neighbor.wav");
        let state = root.join("State");
        Audio {
            sample_rate: 48_000,
            frames: vec![[0.125, -0.125]; 48_000],
        }
        .write_wav(&source)
        .unwrap();
        fs::copy(&source, &other).unwrap();
        let ctx = Context::default();
        theme::install_offscreen(&ctx, false);
        let mut browser = BrowserState::default();
        browser.configure(Some(state.clone()));
        let mut doc = ProjectDocument::new().manifest().clone();
        doc["tracks"] = serde_json::json!([{"type":0}]);
        let mut session = ProjectSession::new(ProjectDocument::new().with_manifest(doc).unwrap());
        let track = session.track_id(0).unwrap();
        browser.request_drop(
            AudioDrop::File(source.clone()),
            session.stamp(),
            AudioImportTarget::Arrangement { track, beat: 0. },
        );
        browser.finish_import(&ctx, &mut session, track);
        let project = root.join("Song.nota");
        ndms_storage::save_as(session.document(), &project).unwrap();
        let reopened = ProjectDocument::open(&project).unwrap();
        let clip = &reopened.manifest()["tracks"][0]["audioClips"][0];
        assert_eq!(clip["source"].as_str(), source.to_str());
        assert!(reopened.resolve_sample(source.to_str().unwrap()).is_err());
        assert!(
            reopened
                .resolve_sample(clip["sample"].as_str().unwrap())
                .unwrap()
                .starts_with(&project)
        );

        let mut app = crate::Desktop::empty(None, Vec::new());
        app.browser.configure(Some(state.clone()));
        let origins = app.browser.origin_paths();
        let mut forged = clip.clone();
        forged["source"] = serde_json::json!(other);
        assert!(
            crate::file_reveal::source(&reopened, &forged, |reference| origins.resolve(reference))
                .is_none()
        );
        let (reference, file) =
            crate::file_reveal::source(&reopened, clip, |reference| origins.resolve(reference))
                .unwrap();
        assert_eq!(file, source);
        let reference = reference.to_owned();
        app.workspace = Some(crate::Workspace::new(reopened, &ctx, false));
        let stamp = app.workspace.as_ref().unwrap().session.stamp();
        let locate = || {
            crate::Action::LocateClip(
                stamp,
                crate::file_reveal::ClipLocation::Browser(reference.clone()),
            )
        };
        app.dispatch(locate(), &ctx);
        assert_eq!(app.browser.files.cursor.as_ref(), Some(&source));
        assert!(!app.browser.in_approved_folder(&source));
        app.browser.preferences.recent.clear();
        app.browser_visible = false;
        app.dispatch(locate(), &ctx);
        assert!(!app.browser_visible);
        app.browser.preferences.roots.push(root.clone());
        let folder_grant = app.browser.origin_paths();
        assert_eq!(folder_grant.resolve(&reference), Some(source.clone()));

        let before = session.document().manifest().clone();
        session.undo(session.stamp()).unwrap();
        assert!(session.document().manifest()["tracks"][0]["audioClips"][0].is_null());
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before);
        for i in 0..20 {
            let path = root.join(format!("Next {i}.wav"));
            Audio {
                sample_rate: 48_000,
                frames: vec![[0.25, -0.25]; 512],
            }
            .write_wav(&path)
            .unwrap();
            browser.request_drop(
                AudioDrop::File(path),
                session.stamp(),
                AudioImportTarget::Arrangement {
                    track,
                    beat: 4. + i as f64 * 4.,
                },
            );
            browser.finish_import(&ctx, &mut session, track);
        }
        let mut app = crate::Desktop::empty(None, Vec::new());
        app.browser.configure(Some(state));
        assert_eq!(app.browser.preferences.recent.len(), 20);
        assert!(!app.browser.preferences.recent.contains(&source));
        let origins = app.browser.origin_paths();
        assert_eq!(origins.resolve(&reference), Some(source.clone()));
        assert!(origins.resolve(other.to_str().unwrap()).is_none());
        assert!(
            origins
                .resolve(root.join("./Original.wav").to_str().unwrap())
                .is_none()
        );
        let reopened = ProjectDocument::open(&project).unwrap();
        let original = reopened.manifest().clone();
        app.workspace = Some(crate::Workspace::new(reopened, &ctx, false));
        ctx.enable_accesskit();
        ctx.style_mut(|style| style.animation_time = 0.);
        app.browser_visible = false;
        app.show_mixer = false;
        app.show_inspector = false;
        for (label, button) in [
            ("Original", egui::PointerButton::Secondary),
            ("Locate ⏵", egui::PointerButton::Primary),
            ("In browser", egui::PointerButton::Primary),
        ] {
            let tree = desktop_frame(&ctx, &mut app, vec![])
                .platform_output
                .accesskit_update
                .unwrap();
            let bounds = tree
                .nodes
                .iter()
                .find(|(_, node)| node.label() == Some(label))
                .unwrap_or_else(|| panic!("Missing {label}"))
                .1
                .bounds()
                .unwrap();
            let pos = pos2(
                (bounds.x0 + bounds.x1) as f32 / 2.,
                (bounds.y0 + bounds.y1) as f32 / 2.,
            );
            let pointer = |pressed| egui::Event::PointerButton {
                pos,
                button,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            desktop_frame(
                &ctx,
                &mut app,
                vec![egui::Event::PointerMoved(pos), pointer(true)],
            );
            desktop_frame(&ctx, &mut app, vec![pointer(false)]);
        }
        assert!(app.browser_visible);
        assert!(app.browser.files.mode == Mode::Browse);
        assert_eq!(app.browser.files.cursor.as_ref(), Some(&source));
        assert!(!app.browser.in_approved_folder(&source));
        let files = desktop_frame(&ctx, &mut app, vec![]);
        assert!(label_position(&files, "Neighbor.wav").is_none());
        assert!(
            files
                .platform_output
                .accesskit_update
                .unwrap()
                .nodes
                .iter()
                .any(|(_, node)| {
                    node.label().or(node.value()) == Some("Original.wav")
                        && node
                            .description()
                            .is_some_and(|s| s.starts_with("Source of the selected audio clip"))
                })
        );
        let session = &app.workspace.as_ref().unwrap().session;
        assert_eq!(session.document().manifest(), &original);
        assert!(!session.can_undo());
        assert!(!app.playback.playing);
        fs::remove_file(&source).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&other, &source).unwrap();
        assert!(folder_grant.resolve(&reference).is_none());
        assert!(app.browser.origin_paths().resolve(&reference).is_none());
    }

    #[test]
    fn sample_drop_matches_the_project_key_and_warps_loops_in_one_undo() {
        let temp = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        let mut doc = ProjectDocument::new().manifest().clone();
        doc["transport"]["key"] = "D".into();
        doc["tracks"] = serde_json::json!([{"type":0}]);
        let mut session = ProjectSession::new(ProjectDocument::new().with_manifest(doc).unwrap());
        let track = session.track_id(0).unwrap();
        let tone = Audio {
            sample_rate: 48_000,
            frames: (0..96_000)
                .map(|i| [(i as f32 * 0.0576).sin() * 0.2; 2])
                .collect(),
        };
        let mut browser = BrowserState::default();
        let folder = temp.path().canonicalize().unwrap();
        browser.preferences.roots.push(folder.clone());
        for (case, name, warp, match_key, beats, semitones) in [
            (0, "Loop_120_Am", None, true, 4., 2),
            (1, "Loop_120_Am", Some(false), true, 0., 2),
            (2, "Loop_120_Am", None, false, 4., 0),
            (3, "One Shot_120_Am", Some(true), true, 0., 0),
        ] {
            let source = folder.join(format!("{name}.wav"));
            if !source.exists() {
                tone.write_wav(&source).unwrap();
            }
            browser.preferences.warp_loops = warp;
            browser.preferences.match_key = match_key;
            let before = session.stamp();
            browser.request_drop(
                AudioDrop::Library(source),
                before,
                AudioImportTarget::Arrangement { track, beat: 0. },
            );
            browser.finish_import(&ctx, &mut session, track);
            assert_eq!(session.stamp().revision, before.revision + 1);
            let path = temp.path().join(format!("song-{case}.nota"));
            ndms_storage::save_as(session.document(), &path).unwrap();
            let reopened = ProjectDocument::open(&path).unwrap();
            let clip = &reopened.manifest()["tracks"][0]["audioClips"][0];
            assert_eq!(clip["name"], name);
            assert!(
                clip.get("source").is_none(),
                "temporary sources stay private"
            );
            assert_eq!(
                clip["pitchSemitones"].as_i64().unwrap_or_default(),
                semitones,
                "{case}"
            );
            assert_eq!(
                clip["warpEnabled"].as_i64().unwrap_or_default() == 1,
                beats > 0.,
                "{case}"
            );
            assert_eq!(
                clip["warpBeats"].as_f64().unwrap_or_default(),
                beats,
                "{case}"
            );
            let rendered = ndms_engine::Renderer::prepare(&reopened, 48_000)
                .unwrap()
                .render(24_000, 257)
                .unwrap();
            assert!(rendered.frames.iter().any(|s| s[0].abs() > 0.001), "{case}");
            let inserted = session.document().manifest().clone();
            session.undo(session.stamp()).unwrap();
            assert!(session.document().sample_files().next().is_none());
            session.redo(session.stamp()).unwrap();
            assert_eq!(session.document().manifest(), &inserted);
            assert_eq!(session.document().sample_files().count(), 1);
            session.undo(session.stamp()).unwrap();
        }
    }

    pub(super) fn write_test_wav(
        path: &Path,
        rate: u32,
        channels: u16,
        tag: u16,
        depth: u16,
        data: &[u8],
    ) {
        let align = channels * (depth / 8);
        let bytes = u32::try_from(data.len()).unwrap();
        let mut wav = b"RIFF".to_vec();
        wav.extend((36 + bytes + bytes % 2).to_le_bytes());
        wav.extend(b"WAVEfmt \x10\0\0\0");
        wav.extend(tag.to_le_bytes());
        wav.extend(channels.to_le_bytes());
        wav.extend(rate.to_le_bytes());
        wav.extend((rate * u32::from(align)).to_le_bytes());
        wav.extend(align.to_le_bytes());
        wav.extend(depth.to_le_bytes());
        wav.extend(b"data");
        wav.extend(bytes.to_le_bytes());
        wav.extend(data);
        if bytes % 2 == 1 {
            wav.push(0);
        }
        fs::write(path, wav).unwrap();
    }

    #[test]
    fn a_local_drop_uses_the_arrangement_lane_and_beat_under_the_pointer() {
        for extension in ["wav", "wave"] {
            check_local_drop(extension, |path| {
                let audio = drop_audio();
                audio.write_wav(path).unwrap();
                audio
            });
        }
    }

    // AudioFile.cpp:28 and AudioImport.cpp:53
    #[test]
    fn f0903_aiff_flac_and_mp3_files_drop_on_the_lane_and_beat_like_wav() {
        check_local_drop("aiff", |path| {
            let mut aiff = b"FORM\0\0\0\x3aAIFFCOMM\0\0\0\x12\0\x02\0\0\0\x03\0\x10".to_vec();
            aiff.extend([0x40, 0x0e, 0xbb, 0x80, 0, 0, 0, 0, 0, 0]);
            aiff.extend(b"SSND\0\0\0\x14\0\0\0\0\0\0\0\0");
            let audio = drop_audio();
            for sample in audio.frames.iter().flatten() {
                aiff.extend(((sample * 32_768.) as i16).to_be_bytes());
            }
            fs::write(path, aiff).unwrap();
            audio
        });
        for (kind, bytes) in [
            (
                "flac",
                &include_bytes!("../../../crates/import/tests/fixtures/impulses.flac")[..],
            ),
            (
                "mp3",
                include_bytes!("../../../crates/import/tests/fixtures/impulses.mp3"),
            ),
        ] {
            check_local_drop(kind, |path| {
                fs::write(path, bytes).unwrap();
                let (audio, channels) = ndms_import::decode(path).unwrap();
                assert_eq!((audio.frames.len(), channels), (5_000, 1));
                audio
            });
        }
    }

    #[test]
    fn a_local_drop_keeps_pcm8_and_float64_samples_through_history_and_save() {
        check_local_drop("wav", |path| {
            let audio = drop_audio();
            write_test_wav(
                path,
                audio.sample_rate,
                2,
                1,
                8,
                &[160, 96, 112, 144, 136, 120],
            );
            audio
        });
        check_local_drop("wav", |path| {
            let audio = drop_audio();
            let bytes: Vec<_> = audio
                .frames
                .iter()
                .flatten()
                .flat_map(|&sample| f64::from(sample).to_le_bytes())
                .collect();
            write_test_wav(path, audio.sample_rate, 2, 3, 64, &bytes);
            audio
        });
    }

    fn drop_audio() -> Audio {
        Audio {
            sample_rate: 48_000,
            frames: vec![[0.25, -0.25], [-0.125, 0.125], [0.0625, -0.0625]],
        }
    }

    fn check_local_drop(kind: &str, write: impl FnOnce(&Path) -> Audio) {
        let temp = tempfile::tempdir().unwrap();
        let library = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
        let root = library.path().canonicalize().unwrap();
        fs::write(root.join("Other.wav"), []).unwrap();
        let file = format!("パルス.{kind}");
        let source = root.join(&file);
        let audio = write(&source);
        let original = fs::read(&source).unwrap();
        let ctx = Context::default();
        theme::install_offscreen(&ctx, false);
        let mut desktop = crate::Desktop::empty(None, Vec::new());
        desktop.browser_visible = true;
        desktop.show_mixer = false;
        desktop.show_inspector = false;
        desktop.browser.configure(Some(temp.path().join("ndms")));
        desktop.browser.approve_folder(&ctx, &root).unwrap();

        let mut workspace = crate::Workspace::new(ProjectDocument::new(), &ctx, false);
        workspace
            .session
            .apply(
                workspace.session.stamp(),
                &[
                    Command::CreateTrack {
                        kind: TrackKind::Audio,
                        name: "Selected lane".into(),
                    },
                    Command::CreateTrack {
                        kind: TrackKind::Audio,
                        name: "Drop lane".into(),
                    },
                ],
            )
            .unwrap();
        workspace.refresh();
        let selected = workspace.session.track_id(0).unwrap();
        let track = workspace.session.track_id(1).unwrap();
        workspace.arrangement.select(selected);
        let expected = workspace.session.stamp();
        desktop.workspace = Some(workspace);

        let deadline = Instant::now() + Duration::from_secs(5);
        while !desktop.browser.scans.is_empty() {
            desktop.poll_panels(&ctx);
            assert!(Instant::now() < deadline, "timed out scanning samples");
            std::thread::sleep(Duration::from_millis(1));
        }

        click_label(&ctx, &mut desktop, "Search files and tags");
        let output = desktop_frame(&ctx, &mut desktop, vec![egui::Event::Text("ﾊﾟﾙｽ".into())]);
        assert!(label_position(&output, "Other.wav").is_none());
        let row = label_position(&output, &file).expect("Unicode search result");
        let lane = label_position(&output, "Drop lane").expect("destination lane");
        // The playhead is at beat zero and the default zoom is 28 points per beat.
        let origin = output
            .shapes
            .iter()
            .find_map(|paint| match &paint.shape {
                egui::Shape::LineSegment { points, stroke }
                    if stroke.color == theme::color(theme::AMBER)
                        && points[0].x == points[1].x
                        && (points[0].y..=points[1].y).contains(&lane.y) =>
                {
                    Some(points[0].x)
                }
                _ => None,
            })
            .expect("arrangement playhead");
        let drop = pos2(origin + 4.0 * 28.0, lane.y);
        desktop_frame(
            &ctx,
            &mut desktop,
            vec![egui::Event::PointerMoved(row), pointer_button(row, true)],
        );
        desktop_frame(
            &ctx,
            &mut desktop,
            vec![egui::Event::PointerMoved(row + vec2(20.0, 0.0))],
        );
        desktop_frame(&ctx, &mut desktop, vec![egui::Event::PointerMoved(drop)]);
        desktop_frame(&ctx, &mut desktop, vec![pointer_button(drop, false)]);

        let deadline = Instant::now() + Duration::from_secs(5);
        while desktop.workspace.as_ref().unwrap().session.stamp() == expected {
            desktop.poll_panels(&ctx);
            assert!(desktop.modal.is_none(), "arrangement drop failed");
            assert!(
                Instant::now() < deadline,
                "timed out importing the dropped sample"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        let workspace = desktop.workspace.as_mut().unwrap();
        let session = &mut workspace.session;
        let current = session.stamp();
        assert_eq!(current.revision, expected.revision + 1);
        let path = temp.path().join("arrangement.nota");
        ndms_storage::save_as(session.document(), &path).unwrap();
        let reopened = ProjectDocument::open(&path).unwrap();
        assert!(
            reopened.manifest()["tracks"][0]["audioClips"]
                .as_array()
                .is_none_or(Vec::is_empty)
        );
        let clips = reopened.manifest()["tracks"][1]["audioClips"]
            .as_array()
            .unwrap();
        assert_eq!(clips.len(), 1);
        let clip = &clips[0];
        assert_eq!(clip["startBeat"], 4.0);
        assert_eq!(clip["name"], "パルス");
        assert_eq!(clip["source"], source.to_str().unwrap());
        assert!(
            session
                .document()
                .resolve_sample(source.to_str().unwrap())
                .is_err()
        );
        assert!(reopened.resolve_sample(source.to_str().unwrap()).is_err());
        desktop.browser.request_drop(
            AudioDrop::Library(source.clone()),
            expected,
            AudioImportTarget::Arrangement { track, beat: 7.0 },
        );
        assert!(
            desktop
                .browser
                .pump(&ctx, session, Some(selected), 0.0)
                .unwrap_err()
                .contains("changed before import")
        );
        assert_eq!(session.stamp(), current);
        assert_eq!(fs::read(&source).unwrap(), original);
        fs::remove_file(&source).unwrap();
        let sample = reopened
            .resolve_sample(clip["sample"].as_str().unwrap())
            .unwrap();
        let saved = Audio::read(&sample).unwrap();
        assert_eq!(saved.sample_rate, audio.sample_rate);
        assert_eq!(saved.frames, audio.frames);
        let mut restarted = BrowserState::default();
        restarted.configure(Some(temp.path().join("ndms")));
        assert_eq!(
            restarted.preferences.recent,
            desktop.browser.preferences.recent
        );
        assert_eq!(restarted.preferences.recent.len(), 1);
        assert_eq!(
            restarted.preferences.recent[0].file_name().unwrap(),
            file.as_str()
        );
        let imported = session.document().manifest().clone();
        session.undo(current).unwrap();
        assert!(
            session.document().manifest()["tracks"][1]["audioClips"]
                .as_array()
                .is_none_or(Vec::is_empty)
        );
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &imported);
    }

    /// The wheel steps the demo input of an effect preset. BrowserView.PresetPreview.cs.
    #[test]
    fn f2154_wheel_over_the_demo_input_steps_through_the_demos() {
        let ctx = Context::default();
        theme::install_offscreen(&ctx, false);
        let mut desktop = crate::Desktop::empty(None, Vec::new());
        desktop.workspace = Some(crate::Workspace::new(ProjectDocument::new(), &ctx, false));
        desktop.browser_visible = true;
        desktop.show_mixer = false;
        desktop.show_inspector = false;
        let effect: Vec<_> = ndms_effects::builtin_parameters(4)
            .unwrap()
            .iter()
            .map(|parameter| parameter.default)
            .collect();
        desktop.browser.preferences.presets = serde_json::from_value(serde_json::json!([
            {"name": "Preview utility", "family": "Audio", "kind": 4, "params": effect},
        ]))
        .unwrap();
        assert!(desktop.browser.reveal_manual_tab("ui:browser.tab.presets"));
        let _ = desktop_frame(&ctx, &mut desktop, vec![]);
        click_label(&ctx, &mut desktop, "Preview utility");
        let choices: Vec<_> = audition::Demo::CHOICES
            .into_iter()
            .filter(|choice| *choice != audition::Demo::Sample)
            .collect();
        let start = desktop.browser.preferences.preset_preview.demo;
        let first = choices.iter().position(|choice| *choice == start).unwrap();
        for (notches, step) in [(-1.0, 1), (-1.0, 2), (1.0, 1)] {
            // Wait until the row with the demo input is drawn.
            let at = (0..200).find_map(|_| {
                let frame = desktop_frame(&ctx, &mut desktop, vec![]);
                let at = frame.shapes.iter().find_map(|paint| match &paint.shape {
                    egui::Shape::Text(text) if text.galley.text().starts_with("Demo input · ") => {
                        Some(text.visual_bounding_rect().center())
                    }
                    _ => None,
                });
                if at.is_none() {
                    std::thread::sleep(Duration::from_millis(10));
                }
                at
            });
            let at = at.expect("demo input");
            desktop_frame(&ctx, &mut desktop, vec![egui::Event::PointerMoved(at)]);
            desktop_frame(
                &ctx,
                &mut desktop,
                vec![egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Line,
                    delta: vec2(0.0, notches),
                    modifiers: egui::Modifiers::NONE,
                }],
            );
            let demo = desktop.browser.preferences.preset_preview.demo;
            assert_eq!(demo, choices[(first + step) % choices.len()]);
        }
        assert!(!desktop.workspace.as_ref().unwrap().session.can_undo());
    }

    #[test]
    fn preset_audition_leaves_the_open_song_and_its_undo_and_redo_unchanged() {
        let ctx = Context::default();
        theme::install_offscreen(&ctx, false);
        let temp = tempfile::tempdir().unwrap();
        let mut source = ProjectSession::new(ProjectDocument::new());
        source
            .apply(
                source.stamp(),
                &[Command::CreateTrack {
                    kind: TrackKind::Audio,
                    name: "Song track".into(),
                }],
            )
            .unwrap();
        let path = temp.path().join("song.nota");
        ndms_storage::save_as(source.document(), &path).unwrap();
        let document = ProjectDocument::open(&path).unwrap();
        let initial = document.manifest().clone();
        let mut workspace = crate::Workspace::new(document, &ctx, false);
        let session = &mut workspace.session;
        let track = session.track_id(0).unwrap();
        session
            .apply(session.stamp(), &[Command::SetVolume { track, value: 0.3 }])
            .unwrap();
        session
            .apply(session.stamp(), &[Command::SetVolume { track, value: 0.8 }])
            .unwrap();
        let next = session.document().manifest().clone();
        session.undo(session.stamp()).unwrap();
        session.mark_saved();
        let expected = session.document().manifest().clone();
        let stamp = session.stamp();
        workspace.refresh();
        let mut desktop = crate::Desktop::empty(None, Vec::new());
        desktop.workspace = Some(workspace);
        desktop.browser_visible = true;
        desktop.show_mixer = false;
        desktop.show_inspector = false;
        let instrument = ndms_instruments::parameter_values(0, None).unwrap();
        let effect: Vec<_> = ndms_effects::builtin_parameters(4)
            .unwrap()
            .iter()
            .map(|parameter| parameter.default)
            .collect();
        desktop.browser.preferences.presets = serde_json::from_value(serde_json::json!([
            {"name": "Preview synth", "family": "Instrument", "kind": 0, "params": instrument},
            {"name": "Preview utility", "family": "Audio", "kind": 4, "params": effect},
        ]))
        .unwrap();

        assert!(desktop.browser.reveal_manual_tab("ui:browser.tab.presets"));
        for label in ["Preview synth", "Preview utility"] {
            let _ = desktop_frame(&ctx, &mut desktop, vec![]);
            click_label(&ctx, &mut desktop, label);
            let frame = desktop_frame(&ctx, &mut desktop, vec![]);
            if label_position(&frame, "Audition preset").is_none() {
                let pos = label_position(&frame, label).expect("visible preset in its branch");
                desktop_frame(
                    &ctx,
                    &mut desktop,
                    vec![
                        egui::Event::PointerMoved(pos),
                        egui::Event::MouseWheel {
                            unit: egui::MouseWheelUnit::Point,
                            delta: vec2(0.0, -56.0),
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                );
                for _ in 0..8 {
                    let frame = desktop_frame(&ctx, &mut desktop, vec![]);
                    if label_position(&frame, "Audition preset").is_some() {
                        break;
                    }
                }
            }
            click_label(&ctx, &mut desktop, "Audition preset");
            let session = &mut desktop.workspace.as_mut().unwrap().session;
            let mut block = None;
            // Look once while the worker still renders, then once more when it is done.
            for wait in [false, true] {
                if block.is_some() {
                    break;
                }
                let changed = desktop
                    .browser
                    .pump_with_audition(&ctx, session, Some(track), 0.0, |audition, _| {
                        if wait {
                            audition.wait_until_prepared();
                        }
                        block = audition.render_prepared()?;
                        Ok(block.is_none())
                    })
                    .unwrap();
                assert!(!changed);
                assert_eq!(session.stamp(), stamp);
                assert_eq!(*session.document().manifest(), expected);
                assert!(!session.is_dirty());
                assert!(session.can_undo() && session.can_redo());
            }
            let pcm = block.unwrap_or_else(|| {
                panic!("preset \"{label}\" did not reach the synthetic endpoint")
            });
            assert!(pcm.frames.iter().flatten().all(|sample| sample.is_finite()));
            assert!(
                pcm.frames
                    .iter()
                    .flatten()
                    .any(|sample| sample.abs() > 0.001)
            );
        }
        let session = &mut desktop.workspace.as_mut().unwrap().session;
        session.undo(session.stamp()).unwrap();
        assert_eq!(*session.document().manifest(), initial);
        assert!(!session.can_undo());
        session.redo(session.stamp()).unwrap();
        assert_eq!(*session.document().manifest(), expected);
        session.redo(session.stamp()).unwrap();
        assert_eq!(*session.document().manifest(), next);
        assert!(!session.can_redo());
        assert_eq!(*ProjectDocument::open(&path).unwrap().manifest(), initial);
    }
}
