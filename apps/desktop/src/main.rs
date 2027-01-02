// SPDX-License-Identifier: AGPL-3.0-only

mod analysis;
mod arrangement;
mod browser;
mod card_actions;
#[cfg(target_os = "linux")]
mod chooser;
mod clip_transfer;
#[cfg(not(target_os = "linux"))]
use rfd as chooser;
mod connections;
mod control_automation;
mod custom_devices;
mod daily_log;
mod devices_editor;
mod downloads;
mod edit_grid;
mod editor;
mod file_reveal;
mod files;
mod freeze;
mod held_input;
#[cfg(target_os = "macos")]
mod mac_menu;
#[cfg(target_os = "macos")]
mod mac_quit;
mod mcp_host;
mod mcp_scripts;
mod midi_drop;
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
mod midi_inputs;
mod midi_monitor;
mod mixer;
mod multisample;
mod operation_progress;
mod palette;
mod playback;
mod project_template;
mod record;
mod scripting;
mod settings;
mod shutdown;
mod song;
mod startup;
mod studio;
mod theme;
mod window_chrome;
mod workspace_ui;

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use eframe::egui::{self, Context, Event, ImeEvent, ViewportCommand};
use ndms_export::{ExportError, ExportOptions};
use ndms_history::{RecoveryInfo, RecoverySession, RecoveryStore};
use ndms_mcp::{McpServer, Toolsets, TransportCommand, TransportView};
use ndms_project::ProjectDocument;
use ndms_scripts::ScriptTransport;
use ndms_session::{Command, ProjectSession, TrackId};

use arrangement::Arrangement;
use playback::{Devices, GraphChange, Playback, RoutingEdit};
use settings::graphics::{self, native::WindowApp};
use song::{Assets, Song};
use startup::unfinished::begin_replacing;

const APP_ID: &str = "ndms.desktop";
const RECOVERY_INTERVAL: Duration = Duration::from_secs(30);
const FINISH_RECORDING: &str = "Finish recording before changing the project or transport.";
const FINISH_STRATA: &str = "Finish the Strata recording before changing the project.";
const FINISH_DIALOG: &str = "Close the dialog on the computer first.";

fn main() -> eframe::Result {
    #[cfg(windows)]
    match settings::updates::apply_pending(|command| command.spawn().map(|_| ())) {
        Ok(true) => return Ok(()),
        Ok(false) => {}
        Err(error) => {
            eprintln!("Could not apply NDMS update: {error}");
            std::process::exit(1);
        }
    }
    if std::env::args_os().nth(1).as_deref()
        == Some(std::ffi::OsStr::new(settings::graphics::PROBE))
    {
        return settings::graphics::probe_adapters();
    }
    #[cfg(target_os = "linux")]
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new(chooser::CHILD)) {
        return chooser::run_child();
    }
    let (mut path, cli_safe_graphics) = match files::initial_path() {
        Ok(args) => args,
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(2);
        }
    };
    let state_root = settings::storage::override_root();
    let graphics_root = state_root.clone().or_else(|| eframe::storage_dir(APP_ID));
    let safe_graphics = cli_safe_graphics
        || std::env::var_os("NDMS_SAFE_GRAPHICS").is_some_and(|value| value == "1")
        || std::env::var("NOTA_SAFE_GRAPHICS")
            .is_ok_and(|value| !value.is_empty() && value.trim() != "0");
    daily_log::start(graphics_root.as_deref());
    let mut graphics = graphics::Startup::load(graphics_root.as_deref(), safe_graphics);
    graphics.resume_fallback();
    let restart = Rc::new(RefCell::new(None));
    let run = graphics.launch(|graphics, app_started| {
        graphics.prepare_attempt()?;
        let mut options = eframe::NativeOptions {
            persistence_path: state_root.as_ref().map(|path| path.join("desktop.ron")),
            viewport: window_chrome::MAIN_CHROME.viewport(
                egui::ViewportBuilder::default()
                    .with_app_id(APP_ID)
                    .with_inner_size([1352.0, 872.0])
                    .with_min_inner_size([940.0, 620.0]),
            ),
            ..Default::default()
        };
        graphics.configure(&mut options);
        let native_method = graphics.native_method();
        let create = |ctx: &Context, storage: Option<&dyn eframe::Storage>, driver| {
            *app_started = true;
            let mut desktop = Desktop::new(
                ctx,
                storage,
                path.take(),
                state_root.clone(),
                graphics,
                driver,
            )?;
            desktop.restart = restart.clone();
            daily_log::info(format_args!("App started · v{}", env!("CARGO_PKG_VERSION")));
            Ok::<_, std::io::Error>(desktop)
        };
        if let Some(method) = native_method {
            #[cfg(target_os = "linux")]
            chooser::use_cpu();
            let file = options
                .persistence_path
                .or_else(|| graphics_root.as_ref().map(|root| root.join("app.ron")));
            graphics::native::run(
                method,
                options.viewport.with_title("NDMS"),
                file,
                |ctx, storage, driver| create(ctx, storage, Some(driver)),
            )
        } else {
            eframe::run_native(
                "NDMS",
                options,
                Box::new(|creation| {
                    Ok(Box::new(create(
                        &creation.egui_ctx,
                        creation.storage,
                        graphics::Driver::from_eframe(creation),
                    )?))
                }),
            )
        }
    });
    if run.is_err() {
        daily_log::error("The window could not open");
    }
    run?;
    if let Some(exit) = restart.take()
        && let Err(error) = exit.finish(cli_safe_graphics)
    {
        daily_log::error("Could not update or restart NDMS");
        eprintln!("Could not update or restart NDMS: {error}");
    }
    Ok(())
}

struct Workspace {
    session: ProjectSession,
    working_copy: Option<ndms_history::WorkingCopy>,
    song: Song,
    assets: Assets,
    arrangement: Arrangement,
    editor: editor::Editor,
    known_instruments:
        std::collections::HashSet<(ndms_session::DeviceId, arrangement::add_track::Instrument)>,
}

impl Workspace {
    fn new(document: ProjectDocument, ctx: &Context, streaming: bool) -> Self {
        let assets = Assets::load_with_streaming(&document, ctx, streaming);
        let session = ProjectSession::new(document);
        let song = Song::read(&session, &assets);
        let mut arrangement = Arrangement::default();
        arrangement.load_layout(session.document().root(), &song);
        if let Some(track) = song.tracks.first() {
            arrangement.select(track.id);
        }
        let known_instruments = arrangement::add_track::instrument_devices(&session).collect();
        Self {
            session,
            known_instruments,
            working_copy: None,
            song,
            assets,
            arrangement,
            editor: editor::Editor::default(),
        }
    }

    /// Let Save write back to a copy that was just made. Without this it asks for a place.
    fn save_in_place(&mut self) {
        {
            self.working_copy = ndms_history::WorkingCopy::from_saved(self.session.document()).ok();
        }
    }

    fn refresh(&mut self) {
        self.song = Song::read(&self.session, &self.assets);
        self.arrangement.sync_selection(&self.session, &self.song);
    }

    fn path(&self) -> Option<&Path> {
        let path = self.session.document().root();
        (!path.as_os_str().is_empty()).then_some(path)
    }

    fn title(&self) -> String {
        self.path().map_or_else(|| "Untitled".into(), files::title)
    }

    fn asset_issues(&self) -> usize {
        self.assets
            .waveforms
            .values()
            .filter(|result| result.is_err())
            .count()
    }

    fn issue_count(&self) -> usize {
        self.song.warnings.len()
            + self.assets.damaged.notices.len()
            + self.asset_issues()
            + usize::from(matches!(self.assets.validation, Some(Err(_))))
    }

    fn selected_track(&self) -> Option<TrackId> {
        self.arrangement.selection.map(|selection| selection.track)
    }

    /// Modular also opens the Master, as Nota does (ModularView.cs:444).
    fn modular_track(&self) -> Option<TrackId> {
        if self.arrangement.master_selected {
            Some(TrackId::MASTER)
        } else {
            self.selected_track()
        }
    }

    fn selected_track_or_master(&self) -> Option<TrackId> {
        let master = self.arrangement.master_selected;
        self.selected_track()
            .or_else(|| master.then_some(TrackId::MASTER))
    }

    fn playable(&self) -> bool {
        matches!(self.assets.validation, Some(Ok(frames)) if frames > 0)
    }

    fn end_beat(&self) -> f64 {
        let Some(Ok(frames)) = self.assets.validation else {
            return self.song.end_beat;
        };
        self.song.tempo.frame_to_beat(frames, song::EXPORT_RATE)
    }
}

enum Transition {
    New,
    Open(PathBuf),
    BrowserOpen {
        path: PathBuf,
        known: bool,
        reviewed: Option<browser::ProjectTarget>,
    },
    Checkout {
        id: String,
        destination: PathBuf,
    },
    /// Take the open project back to one of its versions.
    SwitchVersion(String),
    Restore(PathBuf),
    Quit,
    RestartSettings(settings::Restart),
}

#[derive(Default)]
struct AfterExit {
    restart: Option<(settings::Restart, Option<PathBuf>)>,
    update: Option<settings::updates::Ready>,
}

#[cfg(windows)]
impl AfterExit {
    fn finish(self, cli_safe_graphics: bool) -> std::io::Result<()> {
        let restart = if let Some((settings, project)) = self.restart {
            let project = project.map(std::path::absolute).transpose()?;
            let mut command = startup::restart_command(
                std::env::current_exe()?,
                project,
                cli_safe_graphics,
                settings,
            );
            settings::graphics::clear_restart_override(&mut command);
            Some(command)
        } else {
            None
        };
        if let Some(update) = self.update {
            return update.schedule(restart);
        }
        if let Some(mut command) = restart {
            command.spawn()?;
        }
        Ok(())
    }
}

#[cfg(not(windows))]
impl AfterExit {
    fn finish(self, cli_safe_graphics: bool) -> std::io::Result<()> {
        self.finish_with(cli_safe_graphics, |command| command.spawn().map(|_| ()))
    }

    fn finish_with(
        mut self,
        cli_safe_graphics: bool,
        launch: impl FnOnce(&mut std::process::Command) -> std::io::Result<()>,
    ) -> std::io::Result<()> {
        let exe = match &mut self.update {
            Some(update) => update.apply()?,
            None => std::env::current_exe()?,
        };
        if let Some((settings, project)) = self.restart {
            let mut command = startup::restart_command(exe, project, cli_safe_graphics, settings);
            graphics::clear_restart_override(&mut command);
            if let Err(error) = launch(&mut command) {
                if let Some(mut update) = self.update {
                    update.restore()?;
                }
                return Err(error);
            }
        }
        Ok(())
    }
}

enum SaveDestination {
    WorkingCopy,
    Copy {
        path: PathBuf,
        version: bool,
    },
    /// Another project, once its owner agreed.
    Replace {
        project: Box<ndms_history::Replacement>,
        version: bool,
    },
}

struct PendingProjectSave {
    generation: u64,
    source: PathBuf,
    /// The open plug-in editor is returning its settings.
    capturing: bool,
    cancelled: bool,
    destination: SaveDestination,
    note: Option<String>,
    transition: Option<Transition>,
}

enum Modal {
    TrashBrowserProject(browser::ProjectTarget),
    BrowserDeviceDrop {
        request: browser::device_drop::Request,
        question: &'static str,
    },
    FlattenTrack(ndms_session::Stamp, TrackId),
    LegacyFreeze(freeze::LegacyConfirmation),
    Help(workspace_ui::help::Dialog),
    Changes(Transition),
    Export(workspace_ui::ExportForm),
    ExportFailed {
        form: workspace_ui::ExportForm,
        error: String,
    },
    ExportBeforeTransition(Transition),
    Recovery,
    Rename {
        track: TrackId,
        value: String,
        initial_focus: bool,
    },
    VersionNote {
        stamp: ndms_session::Stamp,
        value: String,
        initial_focus: bool,
    },
    Versions(Box<workspace_ui::history::HistoryBrowser>),
    ReplaceProject {
        project: Box<ndms_history::Replacement>,
        version: bool,
        transition: Option<Transition>,
        note: Option<String>,
    },
    UnfinishedSaves(Vec<startup::unfinished::Found>),
}

impl Modal {
    /// Whether the dialog acts on the revision that was current when it opened.
    fn holds_revision(&self) -> bool {
        match self {
            Self::BrowserDeviceDrop { .. }
            | Self::FlattenTrack(..)
            | Self::LegacyFreeze(_)
            | Self::Changes(_)
            | Self::ExportBeforeTransition(_)
            | Self::VersionNote { .. }
            | Self::Versions(_)
            | Self::ReplaceProject { .. } => true,
            Self::TrashBrowserProject(_)
            | Self::Help(_)
            | Self::Export(_)
            | Self::ExportFailed { .. }
            | Self::Recovery
            | Self::Rename { .. }
            | Self::UnfinishedSaves(_) => false,
        }
    }
}

enum Action {
    BrowserDeviceDrop(browser::device_drop::Request, bool),
    Transition(Transition),
    DismissWelcome,
    ToggleFullscreen,
    ToggleClipMaximized,
    OpenHelp(workspace_ui::help::Dialog),
    OpenUpdates {
        check: bool,
    },
    OpenPicker,
    OpenBrowserProject(PathBuf),
    BrowserProject(browser::ProjectAction),
    TrashBrowserProject(browser::ProjectTarget),
    LocateClip(ndms_session::Stamp, file_reveal::ClipLocation),
    Save,
    SaveVersionWithNote,
    SaveAs {
        version: bool,
    },
    Export,
    CancelExport,
    TrackFreeze(ndms_session::Stamp, freeze::Edit, Vec<TrackId>),
    PasteBounced(ndms_session::Stamp, Option<(TrackId, f64)>),
    ConfirmFlatten(ndms_session::Stamp, TrackId),
    ConfirmLegacyFreeze(freeze::LegacyConfirmation),
    CancelFreeze,
    ForgetCustomApprovals,
    OpenMcp,
    OpenRemote,
    OpenAssistant,
    ToggleAssistant,
    Remote(connections::RemoteAction),
    Assistant(connections::AssistantAction),
    StartMcp,
    StopMcp,
    ImportAudio,
    ImportMosaic,
    ImportAt {
        drop: browser::AudioDrop,
        stamp: ndms_session::Stamp,
        target: ndms_session::AudioImportTarget,
    },
    ImportMidi(
        ndms_session::Stamp,
        ndms_session::MidiImportTarget,
        midi_drop::MidiDrop,
    ),
    OpenClipEditor,
    ShowSelectionDetail(arrangement::SelectionDetail),
    ClipClipboard(arrangement::ClipClipboardAction),
    ClipEdit(ndms_session::Stamp, arrangement::ClipEdit),
    SessionEdit(ndms_session::Stamp, settings::Shortcut),
    TrackEdit(ndms_session::Stamp, arrangement::TrackEdit, Vec<TrackId>),
    ConsolidateClips,
    AnalyzeAudioClip(ndms_session::Stamp, TrackId, usize, analysis::ClipAnalysis),
    HostedApproval {
        approval: devices_editor::HostedApproval,
        processing: devices_editor::HostedProcessing,
    },
    #[cfg(any(
        target_os = "macos",
        all(
            any(windows, target_os = "linux"),
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    ))]
    RackHosted(
        devices_editor::RackHostedRequest,
        Option<ndms_plugins::ApprovedBinary>,
    ),
    #[cfg(any(
        target_os = "macos",
        all(
            any(windows, target_os = "linux"),
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    ))]
    MasterHostedLoad {
        stamp: ndms_session::Stamp,
        slot: usize,
        plugin: ndms_plugins::PluginId,
        action: playback::hosted_loading::Action,
    },
    #[cfg(any(
        target_os = "macos",
        all(
            any(windows, target_os = "linux"),
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    ))]
    MasterHostedApproval {
        stamp: ndms_session::Stamp,
        slot: usize,
        plugin: ndms_session::PluginId,
        enabled: bool,
    },
    Studio(studio::StudioPlayback),
    Recording(record::RecordingAction),
    OpenScripts,
    Grid(settings::Shortcut, egui::ViewportId),
    WindowCommand(settings::Shortcut),
    RollCommand(
        ndms_session::Stamp,
        ndms_session::ClipId,
        settings::Shortcut,
    ),
    OpenPaletteSettings(settings::Page, egui::ViewportId),
    ShowWorkspaceView(View),
    RunPaletteCommand(settings::Shortcut, ndms_session::Stamp, egui::ViewportId),
    ImportCustomDevice,
    ImportPreset,
    TogglePalette,
    InsertPaletteItem(palette::Insert),
    NavigatePaletteTrack(u64, Option<TrackId>, bool),
    AddPaletteModulator(ndms_session::Stamp, TrackId, u8, bool),
    AddBrowserModulator(browser::ModularInsert),
    BrowserHistory(workspace_ui::history::Choice),
    UndoPaletteItem(ndms_session::Stamp),
    ToggleClipTrackMode,
    RunPaletteTool(scripting::ScriptAction),
    OpenPaletteTransform(ndms_session::Stamp, ndms_session::ClipId, &'static str),
    AudioEnvelopeCommand(editor::EnvelopeTarget, editor::EnvelopeCommand),
    Script(scripting::ScriptAction),
    EditCustomScript(ndms_session::Stamp, custom_devices::Device),
    ReviewCustomDevice(ndms_session::Stamp, custom_devices::ReviewTarget),
    MasterCustomDevice(custom_devices::Action),
    PlayStop,
    PlayPause,
    Stop,
    Seek(f64),
    TapTempo(f64),
    ToggleTempoRecording,
    TempoGesture(ndms_session::Stamp, Option<record::tempo::Gesture>),
    TempoField(workspace_ui::transport_readouts::TempoFieldInput),
    ToggleMetronome,
    ToggleFollowPlayhead,
    ShowPlayhead,
    ArrangementCommand(arrangement::ArrangementCommand),
    MoveSession(palette::SessionStep),
    ArrangementNotice(String),
    ToggleAutomationMode,
    MetronomePreset {
        stamp: ndms_session::Stamp,
        bar: u32,
        preset: workspace_ui::metronome::Preset,
    },
    Undo,
    Redo,
    AddTrack(ndms_session::Stamp, arrangement::add_track::AddTrack),
    Commands(Vec<Command>),
    ControllerCommands(Vec<Command>),
    PanelCommands(ndms_session::Stamp, Vec<Command>),
    CommitArticulation(editor::articulation::Commit),
    ReenableAutomation,
    ControlAutomation(ndms_session::Stamp, control_automation::Request),
    DeviceEditorEdit(devices_editor::DeviceEditorEdit),
    SelectTrack(TrackId),
    SelectMixerMaster(u64),
    OpenMixerDevices(u64, TrackId, Option<ndms_session::DeviceId>),
    Rename,
    RenameTrack(TrackId),
    DeviceWindow,
    AudioSettings,
    OutputBuffer(Option<u32>),
    ResetDropouts,
    Recovery,
    History,
    Connect(playback::OutputRoute),
    SetOutputPairs(String, playback::OutputPairs),
    SetClickOutput(String, playback::ClickOutput),
    #[cfg(all(windows, target_pointer_width = "64"))]
    ConnectAsio(playback::AsioSelection),
    #[cfg(all(windows, target_pointer_width = "64"))]
    AsioControlPanel,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Inspector {
    #[default]
    Selection,
    Project,
    Devices,
    Issues,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum View {
    #[default]
    Arrangement,
    Session,
    Modular,
}

struct Notice {
    message: String,
    error: bool,
    /// Reports an audio dropout.
    dropout: bool,
}

struct ExportDraft {
    mode: files::ExportMode,
    options: ExportOptions,
    beats: Option<(f64, f64)>,
    stems_folder: String,
}

struct McpSettings {
    visible: bool,
    port: u16,
    toolsets: String,
    allow_transport: bool,
    host: mcp_host::Grants,
    error: Option<String>,
    server: Option<McpServer>,
    scripts: mcp_scripts::McpScripts,
}

impl Default for McpSettings {
    fn default() -> Self {
        Self {
            visible: false,
            port: 0,
            toolsets: "all".into(),
            allow_transport: false,
            host: Default::default(),
            error: None,
            server: None,
            scripts: mcp_scripts::McpScripts::default(),
        }
    }
}

#[cfg(any(
    target_os = "macos",
    all(
        any(windows, target_os = "linux"),
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
enum PendingBinarySelection {
    Choosing(devices_editor::BinarySelection),
    Staging {
        request: devices_editor::BinarySelection,
        result: std::sync::mpsc::Receiver<Result<ndms_plugins::StagedBinary, String>>,
    },
}

struct PendingConsolidation {
    stamp: ndms_session::Stamp,
    previous: Vec<(TrackId, Option<ndms_session::ClipId>)>,
    isolated: bool,
    result:
        std::sync::mpsc::Receiver<Result<ndms_session::EditPreview, ndms_session::SessionError>>,
}

struct Desktop {
    settings: settings::Settings,
    workspace: Option<Workspace>,
    show_welcome: bool,
    startup: Option<startup::Launch>,
    startup_notes_pending: bool,
    /// Names every running save, so that the next start finds one that stopped.
    saves: Option<RecoveryStore>,
    unfinished_saves: Vec<startup::unfinished::Found>,
    consolidation: Option<PendingConsolidation>,
    card_job: Option<card_actions::Job>,
    strata_capture: Option<card_actions::Capture>,
    midi_drop: Option<midi_drop::Pending>,
    playback: Playback,
    tap_tempo: ndms_transport::TapTempo,
    tempo_recording: record::tempo::TempoRecording,
    parameter_recording: record::parameters::ParameterRecording,
    metronome: workspace_ui::metronome::Editor,
    tap_tempo_until: f64,
    devices: Devices,
    midi_monitor: midi_monitor::Monitor,
    recovery: Option<RecoverySession>,
    recovery_offer: Option<RecoveryInfo>,
    dirty_since: Option<Instant>,
    autosave_at: Option<Instant>,
    recent: workspace_ui::RecentProjects,
    modal: Option<Modal>,
    inspector: Inspector,
    articulation: editor::articulation::Panel,
    notice: Option<Notice>,
    export: Option<files::ExportJob>,
    freeze: Option<freeze::Job>,
    bounce_key_down: bool,
    paste_key: PasteKey,
    export_form: Option<workspace_ui::ExportForm>,
    after_export: Option<Transition>,
    mcp: McpSettings,
    mosaic_import: mcp_host::mosaic_import::Imports,
    multisample: multisample::Creator,
    remote: connections::RemotePanel,
    remote_visible: bool,
    remote_clock: Option<(ndms_session::Stamp, u32, ndms_transport::Transport)>,
    listener_restore: Option<connections::ListenerRestore>,
    assistant: connections::AssistantPanel,
    browser: browser::BrowserState,
    browser_visible: bool,
    analysis: analysis::AnalysisPanel,
    analysis_visible: bool,
    downloads: downloads::Downloads,
    downloads_visible: bool,
    editor_visible: bool,
    devices_detail_visible: bool,
    /// The closed bottom panel comes back on the Clip or Pattern tab.
    detail_reopens_clip: bool,
    clip_maximized: bool,
    focus_clip_toggle: bool,
    view: View,
    studio: studio::StudioState,
    recording: record::RecordingState,
    live_midi_takes: Vec<record::live_midi::MidiTake>,
    device_editor: devices_editor::DeviceEditor,
    pending_project_save: Option<PendingProjectSave>,
    #[cfg(any(
        target_os = "macos",
        all(
            any(windows, target_os = "linux"),
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    ))]
    pending_binary: Option<PendingBinarySelection>,
    scripts: scripting::ScriptPanel,
    script_scene_capture: Option<scripting::SceneCapture>,
    scripts_visible: bool,
    listener_controls_visible: bool,
    palette: Option<palette::Palette>,
    session_bus_scene: Option<(u64, usize)>,
    palette_usage: palette::Usage,
    palette_host: egui::ViewportId,
    palette_return_focus: Option<egui::Id>,
    palette_undo: Option<palette::UndoNotice>,
    palette_kit: Option<palette::PendingKit>,
    palette_sound: Option<palette::PendingSound>,
    /// What's New or About in a window of its own.
    help_window: Option<workspace_ui::help::Dialog>,
    detached: bool,
    show_mixer: bool,
    show_inspector: bool,
    exit_approved: bool,
    shutdown: shutdown::Shutdown,
    restart: Rc<RefCell<Option<AfterExit>>>,
    #[cfg(target_os = "macos")]
    mac_quit: Option<mac_quit::QuitMenu>,
    #[cfg(target_os = "macos")]
    mac_menu: Option<mac_menu::MenuBar>,
    maximized_before_fullscreen: Option<bool>,
    ime_active: bool,
    ime_input: bool,
    title: String,
}

fn hosted_insertion(command: &Command) -> Option<(TrackId, ndms_plugins::PluginId)> {
    match *command {
        Command::InsertNamedHostedPlugin {
            track, plugin_id, ..
        }
        | Command::InsertHostedPlugin {
            track, plugin_id, ..
        }
        | Command::InsertHostedInstrument { track, plugin_id } => Some((track, plugin_id)),
        _ => None,
    }
}

impl Desktop {
    fn new(
        ctx: &Context,
        storage: Option<&dyn eframe::Storage>,
        path: Option<PathBuf>,
        state_root: Option<PathBuf>,
        graphics: graphics::Startup,
        driver: Option<graphics::Driver>,
    ) -> std::io::Result<Self> {
        let recent = storage
            .and_then(|storage| eframe::get_value(storage, "recent"))
            .unwrap_or_default();
        #[cfg(target_os = "macos")]
        let quit = mac_quit::QuitMenu::install(ctx)?;
        let state_root = state_root.or_else(|| eframe::storage_dir(APP_ID));
        let mut app = Self::initialize_preferences(
            ctx,
            state_root.as_deref(),
            settings::Preferences::load(storage),
            storage,
        );
        app.settings
            .apply_startup_language_override(std::env::var_os("NOTA_UI_LANGUAGE").as_deref());
        app.settings.initialize_graphics(graphics, driver);
        app.midi_monitor = midi_monitor::Monitor::load(storage, state_root.as_deref());
        browser::kit_samples::start(ctx, state_root.as_deref());
        app.startup = Some(startup::Launch::start(ctx, recent, path, state_root)?);
        app.startup_notes_pending = true;
        app.recording.restore_loop_record_mode(storage);
        app.recording
            .restore_input_inventory(|| ndms_io::enumerate_audio().ok());
        app.settings.apply_stored_appearance(ctx);
        #[cfg(target_os = "macos")]
        let app = Self {
            mac_quit: Some(quit),
            mac_menu: mac_menu::MenuBar::install(ctx),
            ..app
        };
        Ok(app)
    }

    #[cfg(test)]
    fn initialize(
        ctx: &Context,
        recent: Vec<PathBuf>,
        path: Option<PathBuf>,
        state_root: Option<PathBuf>,
        preferences: settings::Preferences,
    ) -> Self {
        let mut app = Self::initialize_preferences(ctx, state_root.as_deref(), preferences, None);
        let prepared = startup::Prepared::read(recent, path, state_root.as_deref());
        app.finish_startup(prepared, state_root, ctx);
        app
    }

    fn initialize_preferences(
        ctx: &Context,
        state_root: Option<&Path>,
        preferences: settings::Preferences,
        storage: Option<&dyn eframe::Storage>,
    ) -> Self {
        theme::install(ctx);
        let mut app = Self::empty(state_root, Vec::new());
        app.playback.load_custom_approvals(storage);
        app.articulation.load(storage);
        app.palette_usage = palette::Usage::load(storage);
        let mcp = preferences.mcp_listener.clone().unwrap_or_default();
        app.mcp.port = mcp.port;
        app.mcp.toolsets = mcp.toolsets;
        app.remote.set_ports(preferences.remote_listener);
        app.show_mixer = !preferences.dock_sizes.mixer_hidden;
        app.detached = preferences.dock_sizes.mixer_floating;
        app.scripts_visible = preferences.dock_sizes.scripts_shown;
        app.settings.current = preferences;
        app.settings.remember_startup_translation();
        app.settings.load_language_index(storage);
        app.playback.set_streaming(app.settings.current.stream_wav);
        app.playback.set_render_workers(
            app.settings.current.render_workers,
            app.settings.current.lookahead,
        );
        app.playback.load_audio_settings(storage, &mut app.devices);
        app.recording.load_input_device(storage);
        if app.settings.current.count_in_bars == 0
            && let Some(bars) = storage
                .and_then(|storage| eframe::get_value::<i32>(storage, "count_in_bars"))
                .map(|bars| bars.clamp(0, 4) as u8)
        {
            app.settings.current.count_in_bars = bars;
        }
        app.recording.restore_count_in(&app.settings.current);
        app
    }

    fn finish_startup(
        &mut self,
        prepared: startup::Prepared,
        state_root: Option<PathBuf>,
        ctx: &Context,
    ) {
        self.browser.configure(state_root.clone());
        self.browser.open_first_tab();
        self.saves = state_root.as_deref().map(startup::unfinished::store);
        self.unfinished_saves = prepared.unfinished;
        self.recent = prepared.recent;
        if let Some(project) = prepared.project {
            self.finish_open_project(project, ctx);
        } else {
            self.replace(project_template::new(), ctx);
            self.show_welcome = self.settings.current.show_welcome_on_startup;
        }
        self.browser.adopt_default_folders(ctx);
        if let Some(root) = state_root {
            #[cfg(any(all(windows, target_pointer_width = "64"), test))]
            if let Some([old, new]) = self.playback.restore_asio(&root, &mut self.devices) {
                let setups = &mut self.settings.current.audio_input_setups;
                if let Some(setup) = setups.remove(&old) {
                    setups.entry(new).or_insert(setup);
                }
            }
            #[cfg(any(
                target_os = "macos",
                all(
                    any(windows, target_os = "linux"),
                    any(target_arch = "x86_64", target_arch = "aarch64")
                )
            ))]
            match self.playback.recover_hosted_loads(&root) {
                Ok(names) if !names.is_empty() => {
                    self.status(format!("NDMS stopped while loading {}.", names.join(", ")))
                }
                Ok(_) => {}
                Err(error) => self.error("Plug-in load recovery unavailable", error),
            }
            let store = startup::unfinished::store(&root);
            let initialized = store
                .discover()
                .and_then(|offer| store.begin_session().map(|session| (offer, session)));
            match initialized {
                Ok((offer, session)) => {
                    self.modal = offer.as_ref().map(|_| Modal::Recovery);
                    self.recovery_offer = offer;
                    self.recovery = Some(session);
                }
                Err(error) => self.error("Crash recovery unavailable", error),
            }
        }
    }
    fn empty(state_root: Option<&std::path::Path>, recent: Vec<PathBuf>) -> Self {
        Self {
            consolidation: None,
            card_job: None,
            strata_capture: None,
            midi_drop: None,
            settings: settings::Settings::with_state_root(state_root),
            workspace: None,
            show_welcome: false,
            startup: None,
            startup_notes_pending: false,
            saves: None,
            unfinished_saves: Vec::new(),
            playback: Playback::default(),
            tap_tempo: ndms_transport::TapTempo::default(),
            tempo_recording: Default::default(),
            parameter_recording: Default::default(),
            metronome: workspace_ui::metronome::Editor::new(state_root),
            tap_tempo_until: 0.0,
            devices: Devices::default(),
            midi_monitor: midi_monitor::Monitor::default(),
            recovery: None,
            recovery_offer: None,
            dirty_since: None,
            autosave_at: None,
            recent: workspace_ui::RecentProjects::read(recent),
            modal: None,
            inspector: Inspector::default(),
            articulation: Default::default(),
            notice: None,
            export: None,
            freeze: None,
            bounce_key_down: false,
            paste_key: PasteKey::default(),
            export_form: None,
            after_export: None,
            mcp: McpSettings::default(),
            mosaic_import: Default::default(),
            multisample: Default::default(),
            remote: connections::RemotePanel::new(state_root),
            remote_visible: false,
            remote_clock: None,
            listener_restore: None,
            assistant: connections::AssistantPanel::new(state_root),
            browser: browser::BrowserState::default(),
            browser_visible: false,
            downloads: downloads::Downloads::new(state_root),
            downloads_visible: false,
            analysis: analysis::AnalysisPanel::new(state_root),
            analysis_visible: false,
            editor_visible: false,
            devices_detail_visible: false,
            detail_reopens_clip: false,
            clip_maximized: false,
            focus_clip_toggle: false,
            view: View::Arrangement,
            studio: studio::StudioState::default(),
            recording: record::RecordingState::with_recovery_root(state_root),
            live_midi_takes: Vec::new(),
            device_editor: devices_editor::DeviceEditor::default(),
            #[cfg(any(
                target_os = "macos",
                all(
                    any(windows, target_os = "linux"),
                    any(target_arch = "x86_64", target_arch = "aarch64")
                )
            ))]
            pending_binary: None,
            pending_project_save: None,
            scripts: scripting::ScriptPanel::with_state_root(state_root),
            script_scene_capture: None,
            scripts_visible: false,
            listener_controls_visible: false,
            palette: None,
            session_bus_scene: None,
            palette_usage: Default::default(),
            palette_host: egui::ViewportId::ROOT,
            palette_return_focus: None,
            palette_undo: None,
            palette_kit: None,
            palette_sound: None,
            help_window: None,
            detached: false,
            show_mixer: true,
            show_inspector: true,
            exit_approved: false,
            shutdown: shutdown::Shutdown::new(state_root),
            restart: Default::default(),
            #[cfg(target_os = "macos")]
            mac_quit: None,
            #[cfg(target_os = "macos")]
            mac_menu: None,
            maximized_before_fullscreen: None,
            ime_active: false,
            ime_input: false,
            title: "NDMS".into(),
        }
    }

    fn dirty(&self) -> bool {
        self.workspace
            .as_ref()
            .is_some_and(|workspace| workspace.session.is_dirty())
            || self.scripts.unsaved_drafts()
            || self.uncommitted_moves()
    }

    /// Control moves that already play and become a project edit later.
    fn uncommitted_moves(&self) -> bool {
        self.parameter_recording_pending() || self.device_editor.has_live_moves()
    }

    fn path(&self) -> Option<&Path> {
        self.workspace.as_ref().and_then(Workspace::path)
    }

    fn parent(&self) -> Option<&Path> {
        self.path().and_then(Path::parent)
    }

    fn title(&self) -> String {
        self.workspace
            .as_ref()
            .map_or_else(|| "NDMS".into(), Workspace::title)
    }

    fn status(&mut self, message: impl Into<String>) {
        self.notice = Some(Notice {
            message: message.into(),
            error: false,
            dropout: false,
        });
    }

    /// The text stays until the next one replaces it (MainWindowViewModel.cs 213-223). An
    /// error stays.
    fn report_dropout(&mut self, message: String) {
        if self.notice.as_ref().is_none_or(|notice| !notice.error) {
            self.notice = Some(Notice {
                message,
                error: false,
                dropout: true,
            });
        }
    }

    /// Says in the status line that a command does nothing until the take is finished.
    fn waits_for_recording(&mut self) -> bool {
        self.waits_while(self.recording.busy())
    }

    /// The same for a command whose edits a running take follows.
    fn waits_for_locked_take(&mut self) -> bool {
        self.waits_while(self.recording_locks_panels())
    }

    fn waits_while(&mut self, busy: bool) -> bool {
        if busy {
            self.status(self.settings.current.ui_language().text(FINISH_RECORDING));
        }
        busy
    }

    /// `task` is a fixed text, because it also goes into the log.
    fn error(&mut self, task: &str, error: impl std::fmt::Display) {
        daily_log::error(task);
        self.notice = Some(Notice {
            message: format!("{task}. {error}"),
            error: true,
            dropout: false,
        });
    }

    fn remember(&mut self, path: PathBuf) {
        self.recent.record(path);
        self.browser.refresh_projects();
    }

    fn replace(&mut self, document: ProjectDocument, ctx: &Context) {
        if matches!(
            self.modal,
            Some(
                Modal::Changes(_)
                    | Modal::VersionNote { .. }
                    | Modal::TrashBrowserProject(_)
                    | Modal::FlattenTrack(..)
                    | Modal::LegacyFreeze(_)
                    | Modal::Export(_)
                    | Modal::ExportFailed { .. }
                    | Modal::ExportBeforeTransition(_)
            )
        ) {
            self.modal = None;
        }
        self.show_welcome = false;
        self.recent.cancel_opening();
        if !document.root().as_os_str().is_empty() {
            self.remember(document.root().to_path_buf());
        }
        #[cfg(any(
            target_os = "macos",
            all(
                any(windows, target_os = "linux"),
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        ))]
        {
            self.pending_binary = None;
        }
        self.export = None;
        self.freeze = None;
        self.export_form = None;
        self.after_export = None;
        self.analysis.discard_conversion();
        self.playback.replace_project();
        self.tap_tempo.reset();
        self.tempo_recording = Default::default();
        self.parameter_recording = Default::default();
        self.tap_tempo_until = 0.0;
        self.browser.cancel_or_reset();
        self.midi_drop = None;
        self.device_editor.reset_project();
        self.articulation.reset_project();
        self.reset_connections();
        self.assistant.project_opened(&document);
        self.editor_visible = false;
        self.devices_detail_visible = false;
        self.detail_reopens_clip = false;
        self.clip_maximized = false;
        self.focus_clip_toggle = false;
        self.view = View::Arrangement;
        self.studio = studio::StudioState::default();
        self.scripts.reset();
        let workspace = Workspace::new(document, ctx, self.settings.current.stream_wav);
        self.studio.load_routing_layout(&workspace.session);
        self.workspace = Some(workspace);
        self.playback.schedule_output_resume(ctx);
        self.inspector = Inspector::Selection;
        self.dirty_since = None;
        self.autosave_at = None;
        self.clear_snapshot();
    }

    fn restore_custom_approvals(&mut self) {
        if let Some(workspace) = &self.workspace {
            self.playback.restore_custom_approvals(&workspace.session);
        }
    }

    fn clear_snapshot(&mut self) {
        if self.recovery_offer.is_some() {
            return;
        }
        if let Some(recovery) = &mut self.recovery {
            match recovery.dismiss_recovery() {
                Ok(()) => self.shutdown.resolved("autosave"),
                Err(error) => {
                    self.shutdown.failed("autosave");
                    self.error("Could not clear the recovery snapshot", error);
                }
            }
        }
    }

    fn dismiss_offer(&mut self) -> bool {
        let Some(recovery) = &mut self.recovery else {
            return false;
        };
        match recovery.dismiss_recovery() {
            Ok(()) => {
                self.recovery_offer = None;
                true
            }
            Err(error) => {
                self.error("Could not dismiss the recovery snapshot", error);
                false
            }
        }
    }

    fn request_transition(&mut self, transition: Transition, ctx: &Context) {
        if self.strata_capture.is_some() {
            self.status("Finish the Strata recording before leaving this project.");
            return;
        }
        if self.card_job.is_some() {
            self.status("Waiting for the device file to finish…");
            return;
        }
        if self.pending_project_save.is_some() {
            self.status("Waiting for plug-in settings before saving…");
            return;
        }
        if self.recording.busy() {
            self.recording.reveal();
            self.status(
                "Finish recording or keep the recording journal before leaving this project.",
            );
            return;
        }
        if let Some(export) = &self.export
            && !(transition.quits() && export.cancelling())
        {
            if self.after_export.is_none() {
                self.modal = Some(Modal::ExportBeforeTransition(transition));
            }
            return;
        }
        if let Some(job) = &mut self.freeze {
            job.cancel();
            if !transition.quits() {
                job.transition.get_or_insert(transition);
                return;
            }
        }
        if !self.finish_parameter_recording(ctx) {
            return;
        }
        if self.dirty() || self.device_editor.has_plugin_editor() {
            if matches!(
                transition,
                Transition::Quit | Transition::RestartSettings(_)
            ) {
                ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, ViewportCommand::Focus);
            }
            self.modal = Some(Modal::Changes(transition));
        } else {
            self.perform(transition, ctx);
        }
    }

    fn finish_save_transition(&mut self, transition: Transition, saved: bool, ctx: &Context) {
        if saved {
            self.perform(transition, ctx);
        } else {
            self.modal = Some(Modal::Changes(transition));
        }
    }

    fn can_open_browser_project(&self, ctx: &Context) -> bool {
        self.browser_project_controls_available() && !egui::Popup::is_any_open(ctx)
    }

    fn browser_project_controls_available(&self) -> bool {
        self.modal.is_none()
            && !self.settings.is_open()
            && self.pending_project_save.is_none()
            && !self.exit_approved
            && self.after_export.is_none()
    }

    fn browser_project_target(
        &self,
        target: &browser::ProjectTarget,
    ) -> Result<std::fs::File, &'static str> {
        let original = target.original_path();
        let source = original.as_deref().unwrap_or(&target.path);
        let known = self.recent.contains(source) || self.path() == Some(source);
        self.browser.validate_project_target(target, known)
    }

    fn validate_project_trash(&self, target: &browser::ProjectTarget) -> Result<(), &'static str> {
        if target.original_path().is_some() {
            return Err("This project is already in the Trash.");
        }
        if self.path().is_some_and(|path| target.is_at(path)) {
            return Err("Close the current project before moving it to the Trash.");
        }
        if !self.browser.project_trash_root_contains(&target.path) {
            return Err("Choose the project's containing folder as the Projects folder first.");
        }
        if self
            .recovery_offer
            .as_ref()
            .and_then(|offer| offer.original_path.as_deref())
            .is_some_and(|path| target.is_at(path))
        {
            return Err("Resolve the recovery offer before moving this project to the Trash.");
        }
        if !target.user_owned() {
            return Err("This project belongs to another user.");
        }
        self.browser_project_target(target).map(drop)
    }

    fn trash_browser_project(&mut self, target: browser::ProjectTarget) {
        if !self.browser_project_controls_available() {
            return;
        }
        let attempt = self
            .validate_project_trash(&target)
            .map_err(std::io::Error::other)
            .and_then(|()| target.move_to_trash());
        match attempt {
            Ok(()) => {
                self.browser.project_location_changed(&target.path);
                self.recent.forget(&target.path);
                self.status(format!(
                    "Moved {} to Project Trash.",
                    files::title(&target.path)
                ));
            }
            Err(error) => {
                self.browser.refresh_projects();
                self.error("Could not move the project to the Trash", error);
            }
        }
    }

    fn finish_open_project(&mut self, project: startup::Project, ctx: &Context) {
        self.unfinished_saves.extend(project.unfinished);
        match project.contents {
            Ok(startup::Opened {
                document,
                working_copy,
                history,
            }) => {
                daily_log::info(format_args!(
                    "Opened project · {} warning(s)",
                    document.warnings().len()
                ));
                self.replace(document, ctx);
                {
                    let workspace = self.workspace.as_mut().expect("replaced workspace");
                    workspace.working_copy = working_copy;
                }
                self.restore_custom_approvals();
                match history {
                    Ok(()) => self.status(settings::loc_format(
                        "Opened {0}",
                        &[&files::title(&project.path)],
                    )),
                    Err(error) => {
                        self.error("Opened project, but could not read version history", error)
                    }
                }
            }
            Err(error) => {
                self.recent.refresh();
                self.error("Could not open project", error);
            }
        }
    }

    fn perform(&mut self, transition: Transition, ctx: &Context) {
        match transition {
            Transition::New => {
                self.replace(project_template::new(), ctx);
                self.status("New project");
            }
            Transition::BrowserOpen {
                path,
                known,
                reviewed,
            } => {
                let allowed = reviewed.as_ref().map_or_else(
                    || self.browser.can_open_project(&path, known),
                    |target| self.browser_project_target(target).is_ok(),
                );
                if allowed {
                    self.perform(Transition::Open(path), ctx);
                } else {
                    self.error("Could not open project", "The project location changed.");
                }
            }
            Transition::Open(path) => self.finish_open_project(startup::Project::read(path), ctx),
            Transition::Checkout { id, destination } => {
                let Some(bundle) = self.path() else { return };
                match ndms_history::checkout_version(bundle, &id, &destination) {
                    Ok(document) => self.open_checked_out_version(ctx, document),
                    Err(error) => self.error("Could not open this version", error),
                }
            }
            Transition::SwitchVersion(id) => self.switch_version(ctx, &id),
            Transition::Restore(destination) => {
                let Some(offer) = &self.recovery_offer else {
                    return;
                };
                match offer.restore(&destination) {
                    Ok(document) => {
                        self.replace(document, ctx);
                        let workspace = self.workspace.as_mut().expect("replaced workspace");
                        workspace.save_in_place();
                        workspace.session.mark_recovered();
                        let now = Instant::now();
                        self.dirty_since = Some(now);
                        self.autosave_at = Some(now + RECOVERY_INTERVAL);
                        ctx.request_repaint_after(RECOVERY_INTERVAL);
                        self.status(format!(
                            "Recovered {}. Save to keep your edits.",
                            files::title(&destination)
                        ));
                        self.dismiss_offer();
                    }
                    Err(error) => {
                        self.error("Could not recover project", error);
                        self.modal = Some(Modal::Recovery);
                    }
                }
            }
            Transition::Quit | Transition::RestartSettings(_) => {
                if let Transition::RestartSettings(settings) = transition {
                    self.restart.replace(Some(AfterExit {
                        restart: Some((settings, self.path().map(Path::to_path_buf))),
                        update: None,
                    }));
                }
                self.approve_exit(ctx);
            }
        }
    }

    /// Whether Save writes back to the open project instead of asking for a place.
    fn saves_in_place(&self) -> bool {
        self.workspace
            .as_ref()
            .is_some_and(|workspace| workspace.working_copy.is_some())
    }

    fn save_current(&mut self, ctx: &Context) -> bool {
        self.save_project(ctx, None, None)
    }

    fn save_project(
        &mut self,
        ctx: &Context,
        transition: Option<Transition>,
        note: Option<String>,
    ) -> bool {
        if self.saves_in_place() {
            return self.begin_project_save(ctx, SaveDestination::WorkingCopy, transition, note);
        }
        self.save_as(ctx, false, transition, note)
    }

    #[cfg(test)]
    fn save_working_copy(&mut self, ctx: &Context) -> bool {
        self.write_working_copy(ctx, None, None)
    }

    fn write_working_copy(
        &mut self,
        ctx: &Context,
        next: Option<&Transition>,
        note: Option<&str>,
    ) -> bool {
        self.keep_played_parameters(ctx);
        let kept = self.keep_script_drafts(ctx);
        if !self.can_leave_script_text(&kept, next) {
            return false;
        }
        let Some(workspace) = &mut self.workspace else {
            return false;
        };
        let Some(target) = &workspace.working_copy else {
            self.error("Could not save working copy", "The destination changed.");
            return false;
        };
        if note.is_none()
            && !workspace.session.is_dirty()
            && !self.studio.routing_layout_changed()
            && !workspace.arrangement.layout_changed()
        {
            if !workspace.session.is_saved_revision() {
                workspace.session.mark_saved();
            }
            self.midi_monitor.project_saved(&workspace.session);
            self.status("No unsaved changes");
            self.report_script_text(kept);
            return true;
        }
        let document = workspace.session.document();
        let running = begin_replacing(&self.saves, &mut self.playback, document.root());
        let result = match note {
            Some(note) => target.save_with_note(document, note),
            None => {
                target.save_with_recording(document, self.settings.current.record_version_history)
            }
        };
        drop(running);
        let (saved, backup) = match result {
            Ok(saved) => saved,
            Err(error) => {
                self.error("Could not save working copy", error);
                return false;
            }
        };
        let saved = self.finish_saved_copy(ctx, saved, Some(&backup), next);
        self.report_script_text(kept);
        saved
    }

    fn finish_note_placement(&mut self, ctx: &Context) -> bool {
        let open = self.roll_clip();
        let Some(workspace) = &mut self.workspace else {
            return true;
        };
        let stamp = workspace.session.stamp();
        let mut notes = workspace.editor.settle_note_placement(stamp);
        if notes.is_empty() {
            return true;
        }
        if let Some(open) = open {
            notes = open.commands(&workspace.session, notes);
        }
        let mut applied = false;
        self.edit(ctx, |session| {
            let next = session.apply_manual(stamp, &notes)?;
            applied = true;
            Ok(next)
        });
        applied
    }

    fn begin_project_save(
        &mut self,
        ctx: &Context,
        destination: SaveDestination,
        transition: Option<Transition>,
        note: Option<String>,
    ) -> bool {
        if self.pending_project_save.is_some() || self.after_export.is_some() {
            return false;
        }
        if self.recording.capturing() || (transition.is_some() && self.recording.busy()) {
            self.status("Finish recording before saving or leaving this project.");
            if let Some(transition) = transition {
                self.finish_save_transition(transition, false, ctx);
            }
            return false;
        }
        if !self.finish_note_placement(ctx) || !self.finish_parameter_recording(ctx) {
            if let Some(transition) = transition {
                self.finish_save_transition(transition, false, ctx);
            }
            return false;
        }
        let Some(workspace) = &self.workspace else {
            return false;
        };
        let save = PendingProjectSave {
            generation: workspace.session.stamp().generation,
            source: workspace.session.document().root().to_owned(),
            capturing: false,
            cancelled: false,
            destination,
            note,
            transition,
        };
        // A finished take still needs the current revision, so moves made during it stay pending.
        if self.device_editor.has_live_moves() && !self.recording.busy() {
            self.pending_project_save = Some(save);
            self.status("Waiting for plug-in settings before saving…");
            ctx.request_repaint();
            return false;
        }
        self.capture_editor_for_save(ctx, save)
    }

    fn capture_editor_for_save(&mut self, ctx: &Context, mut save: PendingProjectSave) -> bool {
        let Some(workspace) = &self.workspace else {
            return self.complete_project_save(ctx, save, Ok(None));
        };
        match self
            .device_editor
            .begin_project_snapshot(&workspace.session)
        {
            Ok(true) => {
                save.capturing = true;
                self.pending_project_save = Some(save);
                self.status("Waiting for plug-in settings before saving…");
                ctx.request_repaint();
                false
            }
            Ok(false) => self.complete_project_save(ctx, save, Ok(None)),
            Err(error) => self.complete_project_save(ctx, save, Err(error)),
        }
    }

    fn tick_project_save(&mut self, ctx: &Context) {
        let Some(save) = self.pending_project_save.as_ref() else {
            return;
        };
        if !save.capturing {
            // tick_live_plugin_moves turns the last control moves into an edit first.
            if (save.cancelled || !self.device_editor.has_live_moves())
                && let Some(save) = self.pending_project_save.take()
            {
                if save.cancelled {
                    self.complete_project_save(ctx, save, Ok(None));
                } else {
                    self.capture_editor_for_save(ctx, save);
                }
            }
            return;
        }
        let session = self
            .workspace
            .as_mut()
            .filter(|workspace| {
                !self.exit_approved
                    && !self.recording.capturing()
                    && workspace.session.stamp().generation == save.generation
                    && workspace.session.document().root() == save.source
            })
            .map(|workspace| &mut workspace.session);
        if let std::task::Poll::Ready(result) =
            self.device_editor.poll_project_snapshot(ctx, session)
            && let Some(save) = self.pending_project_save.take()
        {
            let captured = result.is_ok();
            self.complete_project_save(ctx, save, result);
            if let Some(change) = self.device_editor.finish_project_snapshot(captured) {
                self.revision_changed_for_graph(ctx, change);
            }
        }
    }

    /// Auto Shift's Auto writes the key that it follows into its own controls, so a saved song
    /// keeps it (AutoShift.cpp:757-770).
    fn keep_followed_keys(&mut self, ctx: &Context) {
        let Some(workspace) = &mut self.workspace else {
            return;
        };
        let session = &mut workspace.session;
        let before = session.stamp();
        let keys = self.playback.followed_keys(session);
        if session
            .keep_found_values(before, keys)
            .is_ok_and(|stamp| stamp != before)
        {
            // The effects that play hold these values already.
            self.revision_changed_for_graph(ctx, GraphChange::Presentation);
        }
    }

    fn complete_project_save(
        &mut self,
        ctx: &Context,
        save: PendingProjectSave,
        snapshot: Result<Option<GraphChange>, String>,
    ) -> bool {
        if self.exit_approved
            || !self.workspace.as_ref().is_some_and(|workspace| {
                workspace.session.stamp().generation == save.generation
                    && workspace.session.document().root() == save.source
            })
        {
            self.error("Project save cancelled", "The editing session changed.");
            return false;
        }
        let saved = match snapshot {
            Ok(change) => {
                if let Some(change) = change {
                    self.revision_changed_for_graph(ctx, change);
                }
                if save.cancelled {
                    self.status("Project save cancelled");
                    false
                } else if save.note.is_some() && !self.settings.current.record_version_history {
                    self.status(
                        self.settings
                            .current
                            .ui_language()
                            .text("Version recording is off."),
                    );
                    false
                } else {
                    self.keep_followed_keys(ctx);
                    match save.destination {
                        SaveDestination::WorkingCopy => self.write_working_copy(
                            ctx,
                            save.transition.as_ref(),
                            save.note.as_deref(),
                        ),
                        SaveDestination::Copy { path, version } => self.write_copy(
                            ctx,
                            &path,
                            version,
                            save.transition.as_ref(),
                            save.note.as_deref(),
                        ),
                        SaveDestination::Replace { project, version } => self.write_replacement(
                            ctx,
                            &project,
                            version,
                            save.transition.as_ref(),
                            save.note.as_deref(),
                        ),
                    }
                }
            }
            Err(error) => {
                self.error(
                    "Could not capture plug-in settings. Project save cancelled",
                    error,
                );
                false
            }
        };
        if saved {
            self.shutdown.resolved("project save");
        }
        if let Some(transition) = save.transition {
            if transition.quits() && !saved && !save.cancelled {
                self.shutdown.failed("project save");
            }
            self.finish_save_transition(transition, saved, ctx);
        }
        saved
    }

    fn update_save_location(&mut self, capture_snapshot: bool) {
        if let Some(workspace) = &self.workspace {
            self.midi_monitor.project_saved(&workspace.session);
        }
        {
            let workspace = self.workspace.as_mut().expect("successful save");
            workspace.working_copy = None;
            self.browser.history.invalidate();
            match ndms_history::WorkingCopy::from_saved(workspace.session.document()) {
                Ok(copy) => workspace.working_copy = Some(copy),
                Err(error) => self.error("Saved. Use Save as for the next edit", error),
            }
        }
        self.autosave_at = None;
        if !capture_snapshot {
            self.clear_snapshot();
        } else if self.recovery_offer.is_none()
            && let Some(recovery) = &mut self.recovery
            && let Some(workspace) = &self.workspace
        {
            let result = recovery.autosave(workspace.session.document(), workspace.path());
            self.autosave_result(result, "Saved, but could not update crash recovery");
        }
    }

    fn save_as(
        &mut self,
        ctx: &Context,
        version: bool,
        transition: Option<Transition>,
        note: Option<String>,
    ) -> bool {
        if version && !self.settings.current.record_version_history {
            self.status(
                self.settings
                    .current
                    .ui_language()
                    .text("Version recording is off."),
            );
            return false;
        }
        if self.pending_project_save.is_some() || self.after_export.is_some() {
            return false;
        }
        let Some(workspace) = &self.workspace else {
            return false;
        };
        let suggestion = if workspace.path().is_some() {
            format!("{} copy", workspace.title())
        } else {
            workspace.title()
        };
        let dialog = if version {
            "Save version as a new project"
        } else {
            "Save project as"
        };
        let language = self.settings.preview().ui_language();
        let parent = self
            .browser
            .project_picker_directory()
            .or_else(|| self.parent());
        let destination =
            files::choose_destination(language.text(dialog), &suggestion, "nota", parent);
        self.save_selected_copy(ctx, destination, version, transition, note)
    }

    #[cfg(test)]
    fn save_as_destination(
        &mut self,
        ctx: &Context,
        destination: Option<PathBuf>,
        version: bool,
        transition: Option<Transition>,
    ) -> bool {
        self.save_selected_copy(ctx, destination, version, transition, None)
    }

    fn save_selected_copy(
        &mut self,
        ctx: &Context,
        destination: Option<PathBuf>,
        version: bool,
        transition: Option<Transition>,
        note: Option<String>,
    ) -> bool {
        let Some(path) = destination else {
            if let Some(transition) = transition {
                self.finish_save_transition(transition, false, ctx);
            }
            return false;
        };
        if let Some(workspace) = &self.workspace
            && let Ok(target) = path.canonicalize()
        {
            if workspace.path() == Some(target.as_path()) {
                if workspace.working_copy.is_some() {
                    return self.begin_project_save(
                        ctx,
                        SaveDestination::WorkingCopy,
                        transition,
                        note,
                    );
                }
            } else if target.join("project.json").is_file() {
                match ndms_history::Replacement::review(&target) {
                    Ok(project) => {
                        self.modal = Some(Modal::ReplaceProject {
                            project: Box::new(project),
                            version,
                            transition,
                            note,
                        });
                    }
                    Err(error) => {
                        self.error("Could not replace the project", error);
                        if let Some(transition) = transition {
                            self.finish_save_transition(transition, false, ctx);
                        }
                    }
                }
                return false;
            }
        }
        self.begin_project_save(
            ctx,
            SaveDestination::Copy { path, version },
            transition,
            note,
        )
    }

    #[cfg(test)]
    fn save_to(&mut self, ctx: &Context, destination: &Path, version: bool) -> bool {
        self.write_copy(ctx, destination, version, None, None)
    }

    fn write_copy(
        &mut self,
        ctx: &Context,
        destination: &Path,
        version: bool,
        next: Option<&Transition>,
        note: Option<&str>,
    ) -> bool {
        self.keep_played_parameters(ctx);
        let kept = self.keep_script_drafts(ctx);
        if !self.can_leave_script_text(&kept, next) {
            return false;
        }
        let Some(workspace) = &self.workspace else {
            return false;
        };
        let document = workspace.session.document();
        if version && !self.settings.current.record_version_history {
            self.status(
                self.settings
                    .current
                    .ui_language()
                    .text("Version recording is off."),
            );
            return false;
        }
        let saved = match note {
            Some(note) => ndms_history::save_version(document, destination, Some(note))
                .map_err(|error| error.to_string()),
            None => files::save_copy(
                document,
                destination,
                self.settings.current.record_version_history,
            ),
        };
        let document = match saved {
            Ok(document) => document,
            Err(error) => {
                self.error("Could not save project", error);
                return false;
            }
        };
        let saved = self.finish_saved_copy(ctx, document, None, next);
        self.report_script_text(kept);
        saved
    }

    /// Save a copy in the place of another project, which stays complete beside it.
    fn write_replacement(
        &mut self,
        ctx: &Context,
        project: &ndms_history::Replacement,
        version: bool,
        next: Option<&Transition>,
        note: Option<&str>,
    ) -> bool {
        let record = self.settings.current.record_version_history;
        if version && !record {
            self.status(
                self.settings
                    .current
                    .ui_language()
                    .text("Version recording is off."),
            );
            return false;
        }
        let kept = self.keep_script_drafts(ctx);
        if !self.can_leave_script_text(&kept, next) {
            return false;
        }
        let running = begin_replacing(&self.saves, &mut self.playback, project.root());
        let Some(workspace) = &self.workspace else {
            return false;
        };
        let result = project.save(workspace.session.document(), record, note);
        drop(running);
        let (document, replaced) = match result {
            Ok(saved) => saved,
            Err(error) => {
                self.error("Could not save project", error);
                return false;
            }
        };
        let saved = self.finish_saved_copy(ctx, document, None, next);
        if let Some(notice) = &mut self.notice {
            let kept = self
                .settings
                .current
                .ui_language()
                .text("The replaced project is in");
            notice
                .message
                .push_str(&format!(" · {kept} {}", replaced.display()));
        }
        self.report_script_text(kept);
        saved
    }

    fn open_checked_out_version(&mut self, ctx: &Context, document: ProjectDocument) {
        let title = files::title(document.root());
        self.replace(document, ctx);
        let workspace = self.workspace.as_mut().expect("replaced workspace");
        workspace.save_in_place();
        self.restore_custom_approvals();
        self.status(format!("Opened version as {title}"));
    }

    fn check_version_copy(&self) -> Result<(), &'static str> {
        if self.device_editor.has_plugin_editor() {
            return Err(
                "The open editor can hold new plug-in settings. Unload the plug-in parameters before copying a version.",
            );
        }
        if self.uncommitted_moves() || self.strata_busy() {
            return Err("Finish editing before copying a version.");
        }
        Ok(())
    }

    fn adopt_saved_copy(
        &mut self,
        ctx: &Context,
        document: ProjectDocument,
        previous: Option<&Path>,
    ) -> bool {
        self.finish_saved_copy(ctx, document, previous, None)
    }

    fn finish_saved_copy(
        &mut self,
        ctx: &Context,
        document: ProjectDocument,
        previous: Option<&Path>,
        next: Option<&Transition>,
    ) -> bool {
        let path = document.root().to_path_buf();
        let workspace = self.workspace.as_mut().expect("workspace already checked");
        let new_location = workspace.path() != Some(path.as_path());
        // Rebase also validates the track sidecars before this revision can go live.
        let change = if previous.is_some()
            && !new_location
            && self.playback.studio_ready(&workspace.session)
            && workspace.session.document().manifest() == document.manifest()
        {
            GraphChange::Presentation
        } else {
            GraphChange::Edit
        };
        let assistant_previous = workspace.session.document_identity().upgrade();
        let adopted = match previous {
            Some(backup) => workspace
                .session
                .mark_saved_after_exchange(document, backup),
            None => workspace.session.mark_saved_as(document),
        };
        match adopted {
            Ok(()) => {
                self.dirty_since = None;
                workspace.assets.refresh(workspace.session.document(), ctx);
                workspace.refresh();
                let layout = self.studio.save_routing_layout(&workspace.session);
                let arrangement_layout = workspace.arrangement.save_layout(&path, &workspace.song);
                let complete = layout.is_ok() && arrangement_layout.is_ok();
                // The old tree goes only after every sidecar of the new one is written.
                let previous = match (previous, &workspace.working_copy) {
                    (Some(backup), Some(copy)) if complete => copy
                        .settle_previous(backup)
                        .unwrap_or_else(|_| Some(backup.to_owned())),
                    _ => previous.map(Path::to_owned),
                };
                let closing = complete && next.is_some_and(Transition::quits);
                if !closing {
                    self.browser.reset_for_saved_copy();
                    self.scripts.reset_for_saved_copy(&workspace.session);
                    if self
                        .playback
                        .update_graph_for_change(ctx, &workspace.session, change)
                    {
                        self.studio
                            .keep_held_slot_after_routing(workspace.session.stamp());
                    }
                    self.browser
                        .poll_import_graph(ctx, &workspace.session, &self.playback);
                }
                if !complete {
                    workspace.session.mark_recovered();
                    self.dirty_since = Some(Instant::now());
                }
                if let Some(before) = &assistant_previous {
                    self.assistant
                        .project_saved(before, workspace.session.document());
                }
                daily_log::info(format_args!(
                    "Saved project · {} warning(s)",
                    workspace.session.document().warnings().len()
                ));
                let title = files::title(&path);
                let mut message = settings::loc_format("Saved {0}", &[&title]);
                for warning in workspace.session.document().warnings() {
                    if warning.contains(": missing plug-in ID.") {
                        message.push_str(" · ");
                        message.push_str(warning);
                    }
                }
                if let Some(backup) = previous {
                    message.push_str(&format!(" · Previous copy in {}", backup.display()));
                }
                if !closing {
                    self.reset_connections();
                }
                self.remember(path);
                self.status(message);
                self.update_save_location(new_location || !complete);
                if let Err(error) = layout {
                    self.error(
                        "Project saved, but routing layout could not be saved",
                        error,
                    );
                }
                if let Err(error) = arrangement_layout {
                    self.error(
                        "Project saved, but Arrangement layout could not be saved",
                        error,
                    );
                }
                complete
            }
            Err(error) => {
                self.error(
                    "Could not switch the editing session to the saved copy",
                    &error,
                );
                self.notice = Some(Notice {
                    message: format!(
                        "Copy saved at {}. Could not switch the editing session to it. {error}",
                        path.display()
                    ),
                    error: true,
                    dropout: false,
                });
                false
            }
        }
    }

    fn edit(
        &mut self,
        ctx: &Context,
        edit: impl FnOnce(
            &mut ProjectSession,
        ) -> Result<ndms_session::Stamp, ndms_session::SessionError>,
    ) {
        if self.strata_busy() {
            return;
        }
        let follows_tempo = self.take_carries_tempo();
        let Some(workspace) = &mut self.workspace else {
            return;
        };
        let previous = workspace.session.stamp();
        let tempo = workspace.session.playback_tempo().ok();
        let routing = self
            .playback
            .has_graph()
            .then(|| RoutingEdit::before(&workspace.session));
        match edit(&mut workspace.session) {
            Ok(stamp) if stamp != previous => {
                let moved = workspace.session.playback_tempo().ok() != tempo;
                let mut change = Self::classify_edit(routing, &workspace.session);
                if follows_tempo
                    && moved
                    && let Some(before) = tempo
                {
                    change = self.carry_take_tempo(before).unwrap_or(change);
                }
                self.revision_changed_for_graph(ctx, change);
            }
            Ok(_) => {}
            Err(error) => self.error("Could not edit project", error),
        }
    }

    /// Say what Undo or Redo did (MainWindow.Menu.cs:55-73).
    pub(crate) fn report_history_step(&mut self, redo: bool, stepped: bool) {
        // A step can succeed and still leave a problem to show.
        if stepped && self.notice.as_ref().is_some_and(|notice| notice.error) {
            return;
        }
        self.status(
            self.settings
                .current
                .ui_language()
                .text(match (redo, stepped) {
                    (false, true) => "Undo",
                    (false, false) => "Nothing to undo",
                    (true, true) => "Redo",
                    (true, false) => "Nothing to redo",
                }),
        );
    }

    /// Undo or redo, then show the devices that the step carried to another track.
    fn step_history(&mut self, ctx: &Context, redo: bool) {
        let Some(workspace) = &self.workspace else {
            return;
        };
        let session = &workspace.session;
        if !(if redo {
            session.can_redo()
        } else {
            session.can_undo()
        }) {
            self.report_history_step(redo, false);
            return;
        }
        let stamp = session.stamp();
        let before = Some(self.device_editor.before_history_step(session));
        self.edit(ctx, |session| {
            if redo {
                session.redo(stamp)
            } else {
                session.undo(stamp)
            }
        });
        if self
            .workspace
            .as_ref()
            .is_some_and(|workspace| workspace.session.stamp() != stamp)
        {
            self.report_history_step(redo, true);
        }
        if let Some(before) = before
            && let Some(workspace) = &mut self.workspace
            && let Some(track) = self
                .device_editor
                .follow_history_step(&workspace.session, before)
        {
            if track == TrackId::MASTER {
                workspace.arrangement.select_master();
            } else if workspace.selected_track() != Some(track) {
                workspace.arrangement.select(track);
            }
        }
    }

    pub(crate) fn browser_device_drop(
        &mut self,
        ctx: &Context,
        request: browser::device_drop::Request,
        confirmed: bool,
    ) {
        use browser::device_drop::Target;

        if self.device_editing_blocked() {
            return;
        }
        let Some(workspace) = &self.workspace else {
            return;
        };
        if request.plugin().is_some_and(|id| {
            !self.settings.current.plugin_visibility.enabled(id)
                || !self
                    .device_editor
                    .browser_plugin_catalog(workspace.session.stamp().generation)
                    .iter()
                    .any(|descriptor| request.matches_plugin(descriptor))
        }) {
            self.status(
                "The dropped plug-in is no longer available in the approved browser catalog.",
            );
            return;
        }
        let plan = match request.plan(&workspace.session) {
            Ok(plan) => plan,
            Err(error) => {
                self.palette_kit = None;
                self.status(error);
                return;
            }
        };
        if !confirmed && let Some(question) = plan.confirmation {
            self.modal = Some(Modal::BrowserDeviceDrop { request, question });
            ctx.request_repaint();
            return;
        }
        if let Some(added) = plan.added {
            self.playback
                .custom_approvals()
                .expect_added(&workspace.session, [added]);
        }
        if !self.edit_device_commands(ctx, Some(plan.stamp), &plan.commands, true) {
            return;
        }
        let from_browser = plan.target.is_browser();
        if from_browser && let Some(key) = palette::browser_usage(&plan.commands) {
            self.palette_usage.record(key, false);
        }
        let Some(workspace) = &mut self.workspace else {
            return;
        };
        let selected = match plan.target {
            Target::Track { track, scene, .. } if track != TrackId::MASTER => {
                workspace.arrangement.select(track);
                Some((track, scene))
            }
            Target::RhythmVoice { track, .. } | Target::Rack { track, .. }
                if track != TrackId::MASTER =>
            {
                workspace.arrangement.select(track);
                Some((track, 0))
            }
            Target::NewAudioTrack | Target::NewTrack { .. } | Target::AddTrack(_) => {
                plan.created_track.map(|track| {
                    workspace.arrangement.select_added_track(track);
                    (track, 0)
                })
            }
            Target::Master
            | Target::Track { .. }
            | Target::Rack { .. }
            | Target::RhythmVoice { .. } => {
                workspace.arrangement.select_master();
                None
            }
        };
        if let Some((track, scene)) = selected {
            self.browser
                .remember_instrument(&workspace.session, track, &plan.commands);
            if from_browser {
                self.studio
                    .select_slot(workspace.session.stamp(), track, scene);
            }
            if self.finish_palette_kit(ctx, plan.stamp, track) {
                self.show_devices_detail();
            }
        }
        ctx.request_repaint();
    }

    /// Give the Custom instruments that the user adds the bundled program, and approve them
    /// with the edit that follows.
    fn fill_custom_starters<'a>(
        &mut self,
        commands: &'a [Command],
    ) -> std::borrow::Cow<'a, [Command]> {
        let (commands, added) = custom_devices::starter::fill(commands);
        if !added.is_empty()
            && let Some(workspace) = &self.workspace
        {
            self.playback
                .custom_approvals()
                .expect_added(&workspace.session, added);
        }
        commands
    }

    fn edit_device_commands(
        &mut self,
        ctx: &Context,
        stamp: Option<ndms_session::Stamp>,
        commands: &[Command],
        manual: bool,
    ) -> bool {
        let commands = &*self.fill_custom_starters(commands);
        let insertion = commands.iter().find_map(hosted_insertion);
        let destination = match commands {
            [
                Command::PasteDeviceClipboard {
                    destination: ndms_session::DeviceClipboardDestination::Track { track, .. },
                    ..
                }
                | Command::TransferDeviceCard {
                    track, copy: true, ..
                }
                | Command::MoveDeviceToTrack {
                    track, copy: true, ..
                },
            ] => Some(*track),
            _ => insertion.map(|(track, _)| track),
        };
        let mut inserted = None;
        let mut accepted = false;
        let transfer = self.workspace.as_ref().and_then(|workspace| {
            self.device_editor
                .begin_transfer(&workspace.session, commands)
        });
        let caught = match (&self.workspace, manual) {
            (Some(workspace), true) => {
                let stamp = stamp.unwrap_or_else(|| workspace.session.stamp());
                self.caught_curves(ctx, stamp, commands)
            }
            _ => Vec::new(),
        };
        self.edit(ctx, |session| {
            let previous = destination.map(|_| {
                session
                    .device_order()
                    .collect::<std::collections::BTreeSet<_>>()
            });
            let stamp = stamp.unwrap_or_else(|| session.stamp());
            let result = if manual {
                session.apply_manual_from(stamp, &caught, commands)
            } else {
                session.apply(stamp, commands)
            };
            accepted = result.is_ok();
            if accepted && let Some((track, previous)) = destination.zip(previous) {
                inserted = session.device_order().find_map(|device| {
                    if previous.contains(&device) {
                        return None;
                    }
                    let plugin = session.plugin_id(device).ok()??;
                    session.hosted_device(track, device, plugin)?;
                    Some((track, device, plugin))
                });
            }
            result
        });
        self.playback.custom_approvals().forget_expected();
        if accepted
            && manual
            && let Some(workspace) = &self.workspace
        {
            self.scripts.manual_controls(&workspace.session, commands);
        }
        if let Some((track, device, plugin)) = inserted
            && let Some(workspace) = self.workspace.as_mut()
        {
            if workspace.selected_track() != Some(track) {
                workspace.arrangement.select(track);
            }
            let session = &workspace.session;
            self.device_editor
                .select_palette_device(session.stamp(), track, device);
            if self.settings.current.open_plugin_editor_on_insert
                && insertion == Some((track, plugin))
            {
                self.device_editor
                    .open_inserted_plugin(session, track, device, plugin);
            }
            self.show_devices_detail();
            ctx.request_repaint();
        }
        if accepted
            && let Some(transfer) = transfer
            && let Some(workspace) = &self.workspace
            && let Some(message) = self
                .device_editor
                .finish_transfer(&workspace.session, transfer)
            && self.notice.is_none()
        {
            self.status(message);
        }
        accepted
    }

    #[cfg(any(
        target_os = "macos",
        all(
            any(windows, target_os = "linux"),
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    ))]
    fn set_rack_hosted(
        &mut self,
        ctx: &Context,
        mut request: devices_editor::RackHostedRequest,
        binary: Option<ndms_plugins::ApprovedBinary>,
    ) {
        if self.device_editing_blocked()
            || self.strata_busy()
            || self.recording.busy()
            || self.recording.holds_transport()
        {
            self.status(
                "Finish recording or the current edit before changing rack plug-in approval.",
            );
            return;
        }
        let Some(workspace) = &mut self.workspace else {
            return;
        };
        let session = &mut workspace.session;
        let (rack_kind, rack_slot) = request
            .rack_slot
            .map_or((ndms_session::DeviceKind::Instrument, 0), |slot| {
                (ndms_session::DeviceKind::Audio, slot)
            });
        if session.stamp() != request.stamp
            || session.device_id(request.track, rack_kind, rack_slot) != Some(request.rack)
        {
            self.error(
                "Could not change rack plug-in approval",
                "The selected rack changed.",
            );
            return;
        }
        let activation = if request.enabled {
            let current = self
                .device_editor
                .rack_plugin_approval(request.plugin, request.address.slot.is_none());
            if !current.is_some_and(|current| match (&binary, current) {
                (None, None) => true,
                (Some(chosen), Some(current)) => chosen.same_approval(&current),
                _ => false,
            }) {
                self.error(
                    "Could not change rack plug-in approval",
                    "Review the plug-in binary again.",
                );
                return;
            }
            let command = request.activation_command();
            let before = request.stamp;
            match session.apply(before, std::slice::from_ref(&command)) {
                Ok(stamp) => {
                    request.stamp = stamp;
                    Some((before, command))
                }
                Err(error) => {
                    self.error("Could not activate rack plug-in", error);
                    return;
                }
            }
        } else {
            None
        };
        let device = session.rack_hosted_id(request.rack, request.address);
        match self.playback.set_rack_hosted(session, request, binary) {
            Ok(released) => {
                let mut activated = false;
                if let Some((before, command)) = activation {
                    activated = request.stamp != before;
                    self.device_editor
                        .finish_child_window_edit(session, before, &[command]);
                }
                self.cancel_freeze();
                if activated {
                    self.revision_changed(ctx);
                } else if !request.enabled {
                    if let Some(device) = device {
                        self.device_editor.revoke_rack_plugin_editor(device);
                    }
                    if released {
                        self.finish_revoked_output(
                            ctx,
                            "Rack plug-in approval revoked. Audio output stopped.",
                        );
                    }
                }
                ctx.request_repaint();
            }
            Err(error) => self.error("Could not change rack plug-in approval", error),
        }
    }

    fn finish_revoked_output(&mut self, ctx: &Context, message: &str) {
        if !self.tempo_recording.transport_armed {
            self.tempo_recording.cancel();
        }
        if !self.finish_transport_automation(ctx)
            && let Some(notice) = &mut self.notice
        {
            notice.message = format!("{message} {}", notice.message);
        } else {
            self.status(message);
        }
    }

    fn dispatch_pending_rack_revocation(&mut self, _ctx: &Context) {
        #[cfg(any(
            target_os = "macos",
            all(
                any(windows, target_os = "linux"),
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        ))]
        if let Some((request, binary)) = self.device_editor.take_rack_hosted_request(false) {
            self.dispatch(Action::RackHosted(request, binary), _ctx);
        }
    }

    fn poll_plugin_editor(&mut self, ctx: &Context, deferred: &mut Vec<Action>) {
        self.dispatch_pending_rack_revocation(ctx);
        #[cfg(any(
            target_os = "macos",
            all(
                any(windows, target_os = "linux"),
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        ))]
        self.device_editor.set_plugin_preferences(&self.settings);
        let session = self.workspace.as_ref().map(|workspace| &workspace.session);
        self.device_editor.poll_plugin(ctx, session);
        #[cfg(any(
            target_os = "macos",
            all(
                any(windows, target_os = "linux"),
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        ))]
        self.poll_plugin_preset(ctx);
        if let Some(workspace) = &self.workspace
            && let Some(released) = self
                .playback
                .revoke_changed_hosted(&workspace.session, &self.device_editor)
        {
            self.cancel_freeze();
            if released {
                self.finish_revoked_output(
                    ctx,
                    "A plug-in changed. Audio output stopped. Review processing approval.",
                );
            } else {
                self.status("A plug-in changed. Review processing approval.");
            }
            ctx.request_repaint();
        }
        if let Some((approval, processing)) = self.device_editor.poll_runtime_approval() {
            deferred.push(Action::HostedApproval {
                approval,
                processing,
            });
        }
    }

    fn dispatch_frame_actions(&mut self, ctx: &Context, actions: Vec<Action>) {
        self.dispatch_pending_rack_revocation(ctx);
        for action in actions {
            self.dispatch(action, ctx);
        }
    }

    fn dispatch_pending_aurora_import(&mut self, ctx: &Context) {
        if !self.device_editing_blocked()
            && !self.strata_busy()
            && self.card_job.is_none()
            && self.pending_project_save.is_none()
            && let Some(workspace) = &self.workspace
            && let Some(command) = self
                .device_editor
                .poll_aurora_import(ctx, &workspace.session)
        {
            // Each import uses the current stamp and gets its own undo step after the visible edits.
            self.dispatch(
                Action::PanelCommands(workspace.session.stamp(), vec![command]),
                ctx,
            );
        }
    }

    fn classify_edit(routing: Option<RoutingEdit>, session: &ProjectSession) -> GraphChange {
        if let Some(change) = routing.as_ref().and_then(|r| r.tempo_change(session)) {
            return change;
        }
        match routing {
            Some(before) if before.presentation_only(session) => GraphChange::Presentation,
            _ => GraphChange::Edit,
        }
    }

    fn revision_changed(&mut self, ctx: &Context) {
        self.revision_changed_for_graph(ctx, GraphChange::Edit);
    }

    fn revision_changed_for_graph(&mut self, ctx: &Context, change: GraphChange) {
        self.carry_take_edit();
        let Some(workspace) = &mut self.workspace else {
            return;
        };
        self.device_editor.retain_aurora_imports(&workspace.session);
        let removed_write = self.parameter_recording.follow_revision(&workspace.session);
        let generation = workspace.session.stamp().generation;
        arrangement::add_track::remember(
            &mut self.settings.current.recent_instruments,
            &mut workspace.known_instruments,
            &workspace.session,
            |id| self.device_editor.approved_instrument_name(generation, id),
        );
        workspace.assets.refresh(workspace.session.document(), ctx);
        self.playback
            .follow_tempo(&workspace.session, &workspace.song.tempo);
        workspace.refresh();
        self.device_editor.prune_compare(&workspace.session);
        if self
            .playback
            .update_graph_for_change(ctx, &workspace.session, change)
        {
            self.studio
                .keep_held_slot_after_routing(workspace.session.stamp());
        }
        self.browser
            .poll_import_graph(ctx, &workspace.session, &self.playback);
        self.notice = None;
        self.follow_unsaved_changes(ctx);
        if removed_write {
            self.error(
                "Could not keep automation recording",
                "The control is no longer available.",
            );
        }
    }

    /// Start or clear the unsaved state that the crash recovery copy follows.
    fn follow_unsaved_changes(&mut self, ctx: &Context) {
        if (self.workspace.as_ref()).is_some_and(|workspace| workspace.session.is_dirty()) {
            let now = Instant::now();
            self.dirty_since.get_or_insert(now);
            self.autosave_at.get_or_insert(now + RECOVERY_INTERVAL);
            ctx.request_repaint_after(RECOVERY_INTERVAL);
        } else {
            self.dirty_since = None;
            self.autosave_at = None;
            self.clear_snapshot();
        }
    }

    fn can_tap_tempo(&self) -> bool {
        self.workspace.is_some()
            && !self.show_welcome
            && !self.exit_approved
            && self.modal.is_none()
            && self.pending_project_save.is_none()
            && !self.settings.is_open()
            && !self.ime_active
            && !self.ime_input
            && self.after_export.is_none()
    }

    /// Play needs nothing to play: Nota starts an empty song too (TransportViewModel.cs 299-303).
    fn play_ready(&self) -> bool {
        self.freeze.is_none()
            && self.workspace.as_ref().is_some_and(|workspace| {
                !matches!(workspace.assets.validation, Some(Err(_)))
                    || self
                        .playback
                        .hosted_plan(&workspace.session)
                        .is_ok_and(|plan| plan.is_active())
            })
    }

    /// Export to a new destination. An existing file stops the export.
    fn begin_export(
        &mut self,
        draft: &ExportDraft,
        ctx: &Context,
        request: Option<&ndms_mcp::HostRequest>,
    ) -> Result<bool, String> {
        if self.device_editor.has_live_moves() {
            return Err("Wait for the plug-in control move to finish and retry.".into());
        }
        match self.choose_export(draft, request) {
            Some(destination) => self.start_export(draft, destination.into(), ctx, request),
            None => Ok(false),
        }
    }

    fn choose_export(
        &self,
        draft: &ExportDraft,
        request: Option<&ndms_mcp::HostRequest>,
    ) -> Option<PathBuf> {
        self.workspace.as_ref()?;
        if self.operation_modal_active() {
            return None;
        }
        let language = self.settings.preview().ui_language();
        let parent = request
            .and_then(|r| self.mcp.host.export_parent(r))
            .or_else(|| self.parent());
        match draft.mode {
            files::ExportMode::Mix => files::choose_destination(
                language.text("Export mix"),
                &match request.map(ndms_mcp::HostRequest::action) {
                    Some(ndms_mcp::HostAction::Export(spec)) => spec.mix_title().to_owned(),
                    // MainWindow.Files.cs 93. Another export does not suggest another name.
                    _ => "Nota Export".to_owned(),
                },
                draft.options.format.extension(),
                parent,
            ),
            files::ExportMode::Stems => {
                files::choose_stems_destination(&draft.stems_folder, parent, language)
            }
        }
    }

    fn start_export(
        &mut self,
        draft: &ExportDraft,
        destination: custom_devices::export::Destination,
        ctx: &Context,
        request: Option<&ndms_mcp::HostRequest>,
    ) -> Result<bool, String> {
        let Some(workspace) = &self.workspace else {
            return Ok(false);
        };
        if self.device_editor.has_live_moves() {
            return Err("Wait for the plug-in control move to finish and retry.".into());
        }
        let options = draft.options_at(&workspace.song.tempo);
        if request
            .is_some_and(|r| r.is_cancelled() || r.expected_stamp() != workspace.session.stamp())
        {
            return Ok(false);
        }
        if request.is_some() && self.scripts.exporting() {
            self.scripts.poll_host(&workspace.session, ctx);
            if !self.scripts.exporting()
                || self.parameter_recording_pending()
                || self.tempo_recording.write_armed()
            {
                return Ok(false);
            }
            if self.playback.playing {
                self.playback.stop();
            }
        }
        let document = workspace
            .session
            .playback_document()
            .map_err(|e| e.to_string())?;
        let job = files::ExportJob::start(
            ctx,
            document.as_ref(),
            destination,
            draft.mode,
            options,
            Some(self.playback.hosted_plan(&workspace.session)?),
        )
        .map_err(|error| error.to_string())?;
        self.export = Some(job);
        self.status("Exporting audio…");
        ctx.request_repaint();
        Ok(true)
    }

    fn cancel_export(&mut self, transition: Option<Transition>) {
        if let Some(export) = &self.export {
            export.cancel();
            self.after_export = transition;
            self.status("Cancelling audio export…");
        }
    }

    fn tick_export(&mut self, ctx: &Context) {
        let Some(result) = self.export.as_ref().and_then(files::ExportJob::poll) else {
            if self.after_export.as_ref().is_some_and(Transition::quits)
                && self
                    .export
                    .as_ref()
                    .is_some_and(files::ExportJob::cancelling)
                && let Some(transition) = self.after_export.take()
            {
                self.request_transition(transition, ctx);
            }
            return;
        };
        let job = self.export.take().expect("export result belongs to a job");
        let form = self.export_form.take();
        if let Some(workspace) = &self.workspace {
            self.mcp.host.finish_export(&result, &workspace.session);
        }
        if result.is_ok() {
            self.shutdown.resolved("audio export");
        }
        match result {
            Ok(report) => self.status(format!(
                "Exported {} {} · {} frames · {}",
                report.files.len(),
                if job.mode == files::ExportMode::Stems {
                    "stems"
                } else {
                    "mix"
                },
                report.frames,
                job.destination.display()
            )),
            Err(ExportError::Cancelled) => self.status("Audio export cancelled"),
            Err(error) => {
                self.error("Could not export audio", &error);
                if self.after_export.as_ref().is_some_and(Transition::quits) {
                    self.after_export = None;
                }
                if matches!(&self.modal, Some(Modal::ExportBeforeTransition(transition)) if transition.quits())
                {
                    self.modal = None;
                }
                self.shutdown.failed("audio export");
                if self.modal.is_none()
                    && self.after_export.is_none()
                    && let Some(form) = form
                {
                    self.modal = Some(Modal::ExportFailed {
                        form,
                        error: error.to_string(),
                    });
                }
            }
        }
        if let Some(transition) = self.after_export.take() {
            self.request_transition(transition, ctx);
        }
    }

    /// Start the MCP server, or move the running one to the port in the settings.
    fn start_mcp(&mut self, ctx: &Context) {
        if self.workspace.is_none() {
            return;
        }
        let port = self.mcp.port;
        let running = self.mcp.server.as_ref().map(|server| server.local_addr());
        if running.is_some_and(|address| port == 0 || port == address.port()) {
            return;
        }
        let toolsets = self.mcp.toolsets.clone();
        match self.listen_mcp(port, &toolsets, ctx) {
            Ok(bound) => {
                self.status(if running.is_some() {
                    "Local MCP server moved to the new port"
                } else {
                    "Local MCP server running"
                });
                self.settings.current.mcp_listener = Some(settings::McpListenerPreferences {
                    port,
                    toolsets,
                    keep_on: Some(bound),
                });
            }
            Err(message) => {
                if let Some(address) = running.filter(|_| self.mcp.server.is_some()) {
                    self.mcp.error = Some(format!("{message} MCP is still on at {address}."));
                }
            }
        }
    }

    /// Open the MCP listener and return its port. A failure is also shown in the MCP settings.
    /// A server that runs already closes once the new port is open, and access given to its
    /// clients ends with it.
    fn listen_mcp(&mut self, port: u16, toolsets: &str, ctx: &Context) -> Result<u16, String> {
        let started = Toolsets::parse(toolsets)
            .and_then(|toolsets| McpServer::start_with_toolsets(port, toolsets));
        let mut server = match started {
            Ok(server) => server,
            Err(error) => {
                daily_log::error(format_args!("MCP server: {}", error.kind()));
                let message =
                    connections::port_in_use(port, &error).unwrap_or_else(|| error.to_string());
                self.mcp.error = Some(message.clone());
                return Err(message);
            }
        };
        let bound = server.local_addr().port();
        if self.mcp.server.is_some() {
            self.stop_mcp();
        }
        server.enable_transport_commands(self.mcp.allow_transport);
        self.mcp.error = None;
        self.mcp.server = Some(server);
        daily_log::info(format_args!(
            "MCP server listening on port {bound} (loopback)"
        ));
        self.tick_mcp(ctx);
        if self.mcp.server.is_none() {
            return Err(self.mcp.error.clone().unwrap_or_default());
        }
        Ok(bound)
    }

    fn tick_mcp(&mut self, ctx: &Context) {
        if self.pending_project_save.is_some() {
            return;
        }
        if let Some(workspace) = &self.workspace {
            self.scripts.poll_host(&workspace.session, ctx);
        }
        if let Err(error) = self.sync_mcp_grants() {
            self.stop_mcp();
            self.mcp.error = Some(error.to_string());
            return;
        }
        let strata = self.strata_busy();
        let strata_open = self.strata_take().is_some();
        let capturing = self.recording.capturing() || strata;
        if let Some(workspace) = &mut self.workspace
            && self.analysis.tick_mcp_analysis(
                ctx,
                &mut workspace.session,
                capturing || self.recording.busy() || self.export.is_some(),
            )
        {
            self.revision_changed(ctx);
        }
        let can_play = self.play_ready();
        if let Some(workspace) = &mut self.workspace {
            // A script run takes this with its project snapshot and renders at it.
            let rate = self.playback.active_render_sample_rate();
            workspace.session.set_render_sample_rate(rate);
        }
        let follows_tempo = self.take_follows_tempo();
        let (Some(server), Some(workspace)) = (&mut self.mcp.server, &mut self.workspace) else {
            return;
        };
        if let Err(error) = self.mcp.scripts.sync_source(
            server,
            &workspace.session,
            self.scripts.mcp_source_share(&workspace.session),
        ) {
            self.scripts.revoke_review();
            let _ = self.mcp.scripts.withdraw_source(server);
            self.mcp.error = Some(error);
        }
        if let Err(error) = self
            .mcp
            .scripts
            .sync(server, &mut self.scripts, &workspace.session)
        {
            self.mcp.error = Some(error);
        }
        if self.modal.is_none() && !self.recording.capturing() && self.after_export.is_none() {
            let end_beat = workspace.end_beat();
            let tempo = &workspace.song.tempo;
            let playback = &mut self.playback;
            let tempo_recording = &mut self.tempo_recording;
            let parameter_recording = &mut self.parameter_recording;
            let before = workspace.session.stamp();
            let routing = playback
                .has_graph()
                .then(|| RoutingEdit::before(&workspace.session));
            let scripts = &mut self.mcp.scripts;
            let mut host_requests = Vec::new();
            let automation_recording =
                parameter_recording.pending(before) || tempo_recording.transport_drag_pending();
            let mut reduced_automation = false;
            let mut automation_error = None;
            let automation_clock_ready = !self.settings.is_open()
                && !self.recording.busy()
                && self.freeze.is_none()
                && self.script_scene_capture.is_none();
            let view = TransportView {
                playing: playback.playing,
                position_beats: playback.beat,
            };
            scripts.session_runtime = if self.mcp.host.shares_session() {
                playback.session_view(&workspace.session).map(|mut view| {
                    self.recording
                        .share_slot_capture(&workspace.session, &mut view);
                    view
                })
            } else {
                None
            };
            let owner = |session: &mut ProjectSession, transport: &mut TransportView, command| {
                let command = match command {
                    ndms_mcp::ProjectOwnerCommand::Transport(command) => command,
                    // Transport.cs:68
                    ndms_mcp::ProjectOwnerCommand::Tempo(bpm) => {
                        let stamp = session.stamp();
                        let writing = tempo_recording.write_armed() && playback.playing;
                        if writing
                            && !(automation_clock_ready && playback.tempo_write_available(session))
                        {
                            return Err("The playback clock is unavailable for Auto Rec.".into());
                        }
                        let after = if writing {
                            tempo_recording.write_at(session, playback.beat, bpm)
                        } else {
                            session.apply_with_manual_tempo(stamp, &[Command::SetTempo { bpm }])
                        };
                        after.map_err(|error| error.to_string())?;
                        return Ok(());
                    }
                    ndms_mcp::ProjectOwnerCommand::DeviceParameters(edit) => {
                        let writing = tempo_recording.write_armed() && playback.playing;
                        if writing
                            && !(automation_clock_ready
                                && playback.parameter_write_available(session))
                        {
                            return Err("The playback clock is unavailable for Auto Rec.".into());
                        }
                        let stamp = session.stamp();
                        return edit.commit_with_playback(
                            session,
                            writing.then_some(playback.beat),
                            |target| parameter_recording.owns(stamp, target),
                            |session, track, chain| {
                                let sender = playback
                                    .continuing_meters(session)
                                    .and_then(|m| m.actions(session, track, chain).cloned());
                                let end = writing.then(|| {
                                    let rate = playback
                                        .active_render_sample_rate()
                                        .unwrap_or(song::EXPORT_RATE);
                                    tempo.beat_at_sample(
                                        tempo.sample_at(playback.beat, rate) + 1.,
                                        rate,
                                    )
                                });
                                (sender, end)
                            },
                        );
                    }
                };
                let edited = (session.stamp() != before)
                    .then(|| playback.follow_unrefreshed_tempo(session, tempo))
                    .flatten();
                let tempo = edited.as_ref().unwrap_or(tempo);
                match command {
                    TransportCommand::Play => {
                        playback.request_play(ctx, session, tempo, end_beat, can_play)?
                    }
                    TransportCommand::Seek { .. } if strata && automation_recording => {
                        return Err(FINISH_STRATA.into());
                    }
                    TransportCommand::Stop | TransportCommand::Seek { .. } => {
                        let tempo = tempo_recording.finish_transport_drag(session, playback.beat);
                        if matches!(tempo, Ok(true)) {
                            playback.release_recorded_tempo();
                        }
                        match parameter_recording.finish(session, playback.beat) {
                            Ok((_, reduced)) => reduced_automation |= reduced,
                            Err(error) if matches!(command, TransportCommand::Stop) => {
                                automation_error = Some(("Could not record automation", error));
                            }
                            Err(error) => return Err(error.to_string()),
                        }
                        if tempo_recording.write_armed() {
                            self.midi_monitor.end_automation_pass();
                        }
                        tempo_recording.cancel();
                        if let Err(error) = tempo {
                            let reason = error.to_string();
                            automation_error = Some(("Could not record tempo", error));
                            if matches!(command, TransportCommand::Seek { .. }) {
                                return Err(reason);
                            }
                        }
                        match command {
                            TransportCommand::Stop => {
                                tempo_recording.stop_transport();
                                playback.stop();
                            }
                            TransportCommand::Seek { beat } => playback.seek(beat),
                            TransportCommand::Play => unreachable!(),
                        }
                    }
                }
                *transport = TransportView {
                    playing: playback.playing,
                    position_beats: playback.beat,
                };
                Ok(())
            };
            let host = |_: &mut ProjectSession, request| host_requests.push(request);
            if strata {
                scripts.cancel_run();
                server.poll_during_loop_recording(
                    &mut workspace.session,
                    view,
                    strata_open,
                    owner,
                    host,
                );
            } else {
                server.poll_with_project_owner(
                    &mut workspace.session,
                    view,
                    automation_recording,
                    owner,
                    |session, invocation| {
                        scripts.submit(session, invocation, ctx, &self.scripts);
                    },
                    host,
                );
                scripts.finish(&mut workspace.session);
            }
            if workspace.session.stamp() != before {
                let change = Self::classify_edit(routing, &workspace.session);
                self.revision_changed_for_graph(ctx, change);
            }
            if let Some((task, error)) = automation_error {
                self.error(task, error);
            } else if reduced_automation {
                self.status(record::parameters::AUTOMATION_POINTS_REDUCED);
            }
            for request in host_requests {
                self.route_mcp_request(ctx, request);
            }
        } else if self.modal.is_none() && self.recording.capturing() && self.after_export.is_none()
        {
            self.mcp.scripts.cancel_run();
            let mut host_requests = Vec::new();
            let playing = self.playback.playing;
            let before = workspace.session.stamp();
            let tempo = workspace.session.playback_tempo().ok();
            server.poll_during_session_recording(
                &mut workspace.session,
                TransportView {
                    playing,
                    position_beats: self.playback.beat,
                },
                |_, edit| follows_tempo && matches!(edit, Command::SetTempo { .. }),
                |_, _, command| match command {
                    // The take already plays on from here.
                    ndms_mcp::ProjectOwnerCommand::Transport(TransportCommand::Play) if playing => {
                        Ok(())
                    }
                    _ => Err(FINISH_RECORDING.into()),
                },
                |_, request| host_requests.push(request),
            );
            if workspace.session.stamp() != before {
                self.tempo_changed(tempo, ctx);
            }
            for request in host_requests {
                self.route_mcp_request(ctx, request);
            }
        } else {
            self.mcp.scripts.cancel_run();
        }
        ctx.request_repaint_after(Duration::from_millis(25));
    }

    #[cfg(any(
        target_os = "macos",
        all(
            any(windows, target_os = "linux"),
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    ))]
    fn tick_binary_selection(&mut self, ctx: &Context) {
        if self.exit_approved || self.pending_project_save.is_some() || self.strata_busy() {
            return;
        }
        let session = self.workspace.as_ref().map(|workspace| &workspace.session);
        let (request, discovered) = match &self.pending_binary {
            Some(PendingBinarySelection::Staging { request, result }) => {
                use std::sync::mpsc::TryRecvError;

                let candidate = match result.try_recv() {
                    Ok(candidate) => candidate,
                    Err(TryRecvError::Disconnected) => Err("Plug-in preparation stopped.".into()),
                    Err(TryRecvError::Empty) => {
                        ctx.request_repaint_after(Duration::from_millis(25));
                        return;
                    }
                };
                self.device_editor
                    .set_binary_candidate(*request, candidate, session);
                self.pending_binary = None;
                ctx.request_repaint();
                return;
            }
            _ if self.modal.is_some() || self.recording.capturing() => return,
            Some(PendingBinarySelection::Choosing(request)) => (*request, None),
            None => {
                let Some(request) = self.device_editor.take_binary_selection_request() else {
                    return;
                };
                request
            }
        };
        self.pending_binary = None;
        if session.is_none_or(|session| session.stamp() != request.stamp) {
            self.device_editor.set_binary_candidate(
                request,
                Err("The project changed before a plug-in could be selected.".into()),
                session,
            );
            return;
        }
        let choice = match discovered {
            Some(path) => std::task::Poll::Ready(Some(downloads::plugin::PluginSource::File(path))),
            None => self.downloads.pick_plugin(ctx, request.format),
        };
        let std::task::Poll::Ready(choice) = choice else {
            self.pending_binary = Some(PendingBinarySelection::Choosing(request));
            return;
        };
        let Some(choice) = choice else {
            self.device_editor.set_binary_candidate(
                request,
                Err("Plug-in selection canceled.".into()),
                session,
            );
            ctx.request_repaint();
            return;
        };
        let (sender, result) = std::sync::mpsc::channel();
        let wake = ctx.clone();
        if let Err(error) = std::thread::Builder::new()
            .name("ndms-plugin-selection".into())
            .spawn(move || {
                let result = choice.stage(request.format);
                let _ = sender.send(result);
                wake.request_repaint();
            })
        {
            self.device_editor
                .set_binary_candidate(request, Err(error.to_string()), session);
        } else {
            self.pending_binary = Some(PendingBinarySelection::Staging { request, result });
        }
    }

    fn begin_consolidation(&mut self, ctx: &Context) {
        let language = self.settings.current.ui_language();
        if self.consolidation.is_some() {
            self.status(language.text("Consolidating clips…"));
            return;
        }
        let Some(workspace) = &self.workspace else {
            return;
        };
        let selection = match workspace
            .arrangement
            .consolidation_selection(&workspace.session, &workspace.song)
        {
            Ok(selection) => selection,
            Err(error) => {
                self.status(language.text(error));
                return;
            }
        };
        let stamp = workspace.session.stamp();
        let previous = selection
            .tracks
            .iter()
            .map(|&track| {
                let last = workspace
                    .song
                    .track(track)
                    .and_then(|track| {
                        arrangement::last_consolidation_clip(&workspace.session, track)
                    })
                    .map(|(_, id)| id);
                (track, last)
            })
            .collect();
        let prepare = workspace.session.prepare_consolidation(
            selection.tracks,
            selection.start,
            selection.end,
            self.playback.active_render_sample_rate().unwrap_or(48_000),
        );
        let (sender, result) = std::sync::mpsc::channel();
        let wake = ctx.clone();
        match std::thread::Builder::new()
            .name("ndms-consolidate".into())
            .spawn(move || {
                let _ = sender.send(prepare());
                wake.request_repaint();
            }) {
            Ok(_) => {
                self.consolidation = Some(PendingConsolidation {
                    stamp,
                    previous,
                    isolated: selection.isolated,
                    result,
                });
                self.status(language.text("Consolidating clips…"));
            }
            Err(error) => self.error(language.text("Could not consolidate clips"), error),
        }
    }

    fn tick_consolidation(&mut self, ctx: &Context) {
        if self.exit_approved
            || self.recording.capturing()
            || self.modal.is_some()
            || self.pending_project_save.is_some()
        {
            return;
        }
        let Some(pending) = &self.consolidation else {
            return;
        };
        let result = match pending.result.try_recv() {
            Ok(result) => result.map_err(|error| error.to_string()),
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                Err("Clip consolidation stopped.".into())
            }
        };
        let pending = self.consolidation.take().expect("pending consolidation");
        let language = self.settings.current.ui_language();
        let Some(workspace) = &mut self.workspace else {
            return;
        };
        if workspace.session.stamp() != pending.stamp {
            self.error(
                language.text("Could not consolidate clips"),
                language.text("The project changed while the clips were being rendered."),
            );
            return;
        }
        match result.and_then(|preview| {
            workspace
                .session
                .commit_preview(preview)
                .map_err(|error| error.to_string())
        }) {
            Ok(stamp) if stamp != pending.stamp => {
                self.revision_changed(ctx);
                let workspace = self.workspace.as_mut().expect("active workspace");
                workspace.arrangement.select_consolidated(
                    &workspace.session,
                    &workspace.song,
                    pending.previous,
                    pending.isolated,
                );
                self.status(language.text("Clips consolidated"));
            }
            Ok(_) => self.status(language.text("The selection contains no clips to consolidate.")),
            Err(error) => self.error(language.text("Could not consolidate clips"), error),
        }
    }

    fn reject_duplicate(&mut self, commands: &[Command]) {
        if matches!(commands.first(), Some(Command::DuplicateNote { .. }))
            && let Some(workspace) = &mut self.workspace
        {
            workspace.editor.reject_duplicate();
        }
    }

    fn follow_arm_selection(&mut self, ctx: &Context) {
        let Some(workspace) = &mut self.workspace else {
            return;
        };
        let selected = workspace.selected_track();
        let previous =
            std::mem::replace(&mut workspace.arrangement.followed_arm_selection, selected);
        if previous == selected
            || self.show_welcome
            || !self.settings.current.arm_on_select
            || self.recording.busy()
            || self.pending_project_save.is_some()
        {
            return;
        }
        let Some(track) = selected else {
            return;
        };
        let stamp = workspace.session.stamp();
        let commands =
            mixer::group_link::GroupLinks::read(&workspace.session).follow_selection(track);
        if !commands.is_empty() {
            self.edit(ctx, |session| session.apply(stamp, &commands));
            if let Some(workspace) = &self.workspace
                && self.view == View::Session
            {
                self.studio
                    .keep_selection_after_auto_arm(stamp, workspace.session.stamp(), track);
            }
        }
    }

    fn show_selection_detail(&mut self, detail: arrangement::SelectionDetail, ctx: &Context) {
        let Some(workspace) = &mut self.workspace else {
            return;
        };
        let selection = workspace.arrangement.selection;
        if selection.is_none() && !workspace.arrangement.master_selected {
            return;
        }
        if matches!(detail, arrangement::SelectionDetail::Follow) {
            // An open editor follows by itself. Every other panel shows the devices, and a
            // closed one opens only with the setting (DetailDecision.cs 20-23).
            if !self.editor_visible && !workspace.editor.is_floating() {
                self.detail_reopens_clip = false;
                if self.devices_detail_visible || self.settings.current.open_detail_on_select {
                    self.show_devices_detail();
                    ctx.request_repaint();
                }
            }
            return;
        }
        let Some(selection) = selection else {
            self.show_devices_detail();
            ctx.request_repaint();
            return;
        };
        if self.view == View::Arrangement
            && record::live_midi::MidiTake::editor_target(
                &self.live_midi_takes,
                None,
                Some(selection),
            )
            .is_some()
        {
            self.editor_visible = true;
            self.devices_detail_visible = false;
        } else if selection.clip.is_some() {
            workspace.editor.select_detail_tab(false);
            let together = matches!(detail, arrangement::SelectionDetail::OpenSelectedMidi);
            if together {
                self.settings.current.clip_panel.track_mode = false;
            }
            if !self.settings.current.clip_panel.track_mode {
                let additional = workspace
                    .arrangement
                    .additional_midi_selections(&workspace.session, &workspace.song);
                if let Some(id) = editor::Editor::palette_target(
                    &workspace.session,
                    &workspace.song,
                    Some(selection),
                ) {
                    workspace
                        .editor
                        .open_arrangement_clips((id, selection), additional);
                }
            }
            self.editor_visible = true;
            self.devices_detail_visible = false;
        } else {
            self.show_devices_detail();
        }
        ctx.request_repaint();
    }

    fn show_devices_detail(&mut self) {
        self.devices_detail_visible = true;
        self.clip_maximized = false;
        self.focus_clip_toggle = false;
        if let Some(workspace) = &mut self.workspace
            && !workspace.editor.is_floating()
        {
            self.editor_visible = false;
            workspace.editor.cancel_gestures();
        }
    }

    fn apply_custom_device_action(
        &mut self,
        action: custom_devices::Action,
        ctx: &Context,
    ) -> Result<Option<custom_devices::Notice>, String> {
        let session = &self
            .workspace
            .as_ref()
            .ok_or("This project has been closed.")?
            .session;
        use custom_devices::{Action, Notice, library::Card};

        if let Action::ReviewReplacement {
            stamp,
            device,
            source,
            samples,
        } = action
        {
            if stamp != session.stamp() {
                return Err(
                    "The project changed. Open the current device before continuing.".into(),
                );
            }
            return self
                .playback
                .review_custom_replacement(session, device, &source, samples)
                .map(Some);
        }
        if let Action::ApplyReviewed(reviewed) = action {
            if self.device_editing_blocked()
                || self.pending_project_save.is_some()
                || self.recording.busy()
                || self.strata_busy()
            {
                return Err("Finish the current operation before switching the device.".into());
            }
            if !reviewed.live() {
                let session = &mut self.workspace.as_mut().expect("open project").session;
                let mut notice = self.playback.apply_stopped_custom(session, *reviewed)?;
                self.revision_changed(ctx);
                if let Notice::ReplacementApplied {
                    review, library, ..
                } = &mut notice
                    && self.browser.saved_devices.available()
                    && let Ok(card) = self.browser.saved_devices.card(review)
                {
                    *library = card;
                }
                return Ok(Some(notice));
            }
            let device = reviewed.successor.target;
            self.playback
                .begin_custom_replacement(ctx, session, reviewed)?;
            return Ok(Some(Notice::ReplacementQueued(device)));
        }
        if let Action::LoadSample {
            stamp,
            device,
            slot,
            source,
        } = action
        {
            self.begin_custom_sample(ctx, stamp, device.id, slot, source)?;
            return Ok(None);
        }
        if let Action::ClearSample {
            stamp,
            device,
            slot,
        } = action
        {
            let clear = ndms_session::Command::SetCustomDeviceSample {
                device: device.id,
                slot,
                wav: None,
            };
            let preview = session
                .preview(stamp, std::slice::from_ref(&clear))
                .map_err(|error| error.to_string())?;
            self.playback.custom_approvals().cover_own_edit(
                session,
                device.id,
                preview.document(),
                custom_devices::OwnEdit::Samples,
            );
            self.dispatch(crate::Action::Commands(vec![clear]), ctx);
            return Ok(None);
        }
        if let Action::Export {
            stamp,
            device,
            path,
            reviewed,
        } = action
        {
            self.browser.saved_devices.export_device(
                session,
                stamp,
                device,
                reviewed.as_deref(),
                &path,
            )?;
            return Ok(Some(Notice::Exported(device)));
        }
        if let Action::Library {
            stamp,
            device,
            review,
            expected,
            intent,
        } = action
        {
            let used = matches!(intent, Card::UseSaved);
            let renames = matches!(intent, Card::SaveAs(_));
            let approvals = self.playback.custom_approvals();
            let mut approved = matches!(intent, Card::Save)
                .then(|| approvals.approved_program(session, device.into()))
                .flatten();
            let known = expected
                .as_deref()
                .filter(|_| used)
                .and_then(|entry| self.browser.saved_devices.known(entry));
            let preview = self.browser.saved_devices.apply_card(
                session,
                stamp,
                device,
                &review,
                expected.as_deref(),
                intent,
            )?;
            let library = self.browser.saved_devices.card(&review)?;
            if let Some(preview) = preview {
                if renames {
                    approved = approvals.cover_own_edit(
                        session,
                        device.id,
                        preview.document(),
                        custom_devices::OwnEdit::Rename,
                    );
                }
                if let Some(known) = known {
                    let place = custom_devices::added::Place::Existing(device.id);
                    approvals.expect_added(session, [(place, known)]);
                }
                let mut accepted = false;
                self.edit(ctx, |session| {
                    let result = session.commit_preview(preview);
                    accepted = result.is_ok();
                    result
                });
                self.playback.custom_approvals().forget_expected();
                if !accepted {
                    return Err(if used {
                        "Could not use the saved device version in this project."
                    } else {
                        "The library copy was saved. The project device name could not be updated."
                    }
                    .into());
                }
            }
            // The user can add this copy without another review until the app closes.
            if let Some(program) = approved {
                self.browser.saved_devices.trust_saved(program);
            }
            return Ok(Some(if used {
                Notice::LibraryUsed(device)
            } else {
                Notice::LibrarySaved(device, library)
            }));
        }
        let inspect_library =
            matches!(action, Action::Inspect { .. }) && self.browser.saved_devices.available();
        let revoked = if let Action::Revoke { device, .. } = &action {
            let approvals = self.playback.custom_approvals();
            approvals.approved_program(session, *device)
        } else {
            None
        };
        let mut notice = self.playback.apply_custom_action(session, action)?;
        if let Some(program) = revoked {
            self.browser.saved_devices.distrust(|own| own == program);
        }
        if inspect_library
            && let Some(Notice::Inspected {
                review, library, ..
            }) = &mut notice
        {
            *library = self.browser.saved_devices.card(review)?;
        }
        if matches!(
            notice,
            Some(custom_devices::Notice::Approved { .. } | custom_devices::Notice::Revoked(_))
        ) && let Some(job) = &self.freeze
        {
            job.cancel();
        }
        if matches!(notice, Some(custom_devices::Notice::Revoked(_)))
            && let Some(job) = &self.export
        {
            job.cancel();
        }
        Ok(notice)
    }

    fn can_open_updates(&self) -> bool {
        self.startup.is_none()
            && self.pending_project_save.is_none()
            && !self.strata_busy()
            && self.modal.is_none()
            && !self.operation_modal_active()
            && !self.exit_approved
    }

    /// Whether the running take keeps `action` from changing the project or the transport.
    fn take_refuses(&self, action: &Action) -> bool {
        self.recording.capturing()
            && !self.arrangement_parameter_action(action)
            && !self.take_follows(action)
            && matches!(
                action,
                Action::Commands(_)
                    | Action::ControllerCommands(_)
                    | Action::PanelCommands(..)
                    | Action::CommitArticulation(_)
                    | Action::MetronomePreset { .. }
                    | Action::ReenableAutomation
                    | Action::ControlAutomation(..)
                    | Action::DeviceEditorEdit(_)
                    | Action::ClipClipboard(_)
                    | Action::PasteBounced(..)
                    | Action::ClipEdit(..)
                    | Action::SessionEdit(..)
                    | Action::TrackEdit(..)
                    | Action::ConsolidateClips
                    | Action::AnalyzeAudioClip(..)
                    | Action::Save
                    | Action::SaveVersionWithNote
                    | Action::SaveAs { .. }
                    | Action::PlayStop
                    | Action::PlayPause
                    | Action::Stop
                    | Action::Seek(_)
                    | Action::Undo
                    | Action::Redo
                    | Action::AddTrack(..)
                    | Action::ImportAudio
                    | Action::ImportMosaic
                    | Action::ImportAt { .. }
                    | Action::ImportMidi(..)
                    | Action::Export
                    | Action::StartMcp
            )
    }

    /// Run an action from a phone as the computer would, and tell the phone why nothing came of it.
    fn dispatch_from_phone(&mut self, connection: u64, action: Action, ctx: &Context) {
        let stamp = |app: &Self| app.workspace.as_ref().map(|open| open.session.stamp());
        let before = stamp(self);
        let earlier = self.notice.take();
        let undo = matches!(action, Action::Undo);
        self.dispatch(action, ctx);
        let changed = stamp(self) != before;
        match &self.notice {
            Some(notice) if !changed => self.remote.toast(connection, &notice.message),
            Some(_) => {}
            None => self.notice = earlier,
        }
        if undo && changed {
            self.remote.toast(connection, ndms_remote::UNDONE);
        }
    }

    fn dispatch(&mut self, mut action: Action, ctx: &Context) {
        if self.exit_approved || self.pending_project_save.is_some() {
            return;
        }
        let stops_transport = matches!(action, Action::Stop | Action::PlayStop | Action::PlayPause);
        if (stops_transport || matches!(action, Action::Seek(_)))
            && !self.tempo_recording.transport_armed
        {
            self.tempo_recording.cancel();
        }
        if self.recording.slot_take_in_progress() && stops_transport {
            self.stop_slot_capture(None);
            if let (Action::PlayPause, Some(workspace)) = (&action, &self.workspace) {
                self.playback.pause(&workspace.song.tempo);
            } else {
                self.playback.stop();
            }
            return;
        }
        let recording_stop = stops_transport && self.recording.can_stop();
        if recording_stop {
            let owns_transport = self.recording.arrangement_count_in_transport();
            self.recording_action(record::RecordingAction::Stop, ctx);
            if owns_transport || !self.playback.playing {
                return;
            }
        }
        // The running processor owns the take until its complete loop has been copied. It keeps its
        // own time, so the playhead may move unless that would write automation.
        if self.strata_busy()
            && (!matches!(action, Action::Seek(_)) || self.parameter_recording_pending())
            && !matches!(
                action,
                Action::Stop
                    | Action::PlayStop
                    | Action::PlayPause
                    | Action::StopMcp
                    | Action::Transition(_)
                    | Action::SelectTrack(_)
                    | Action::SelectMixerMaster(_)
                    | Action::OpenMixerDevices(..)
                    | Action::ShowSelectionDetail(_)
                    | Action::ShowPlayhead
                    | Action::ToggleFollowPlayhead
                    | Action::ToggleFullscreen
                    | Action::DeviceWindow
                    | Action::AudioSettings
                    | Action::ResetDropouts
            )
        {
            if let Action::PanelCommands(_, commands) = &action {
                self.reject_duplicate(commands);
            }
            self.status(FINISH_STRATA);
            return;
        }
        if self.step_take_tempo(&action, ctx) {
            return;
        }
        if let Action::PanelCommands(stamp, commands) = &action
            && self.stage_recording_arms(*stamp, commands, ctx)
        {
            return;
        }
        if !recording_stop {
            self.sync_take_tempo_edit(&mut action, ctx);
        }
        if !recording_stop && self.take_refuses(&action) {
            if let Action::PanelCommands(_, commands) = &action {
                self.reject_duplicate(commands);
            }
            self.status(self.settings.current.ui_language().text(FINISH_RECORDING));
            return;
        }
        match action {
            Action::Transition(transition) => self.request_transition(transition, ctx),
            Action::DismissWelcome if self.recent.opening().is_some() => {}
            Action::DismissWelcome => {
                self.show_welcome = false;
                ctx.request_repaint();
            }
            Action::ToggleFullscreen => self.toggle_fullscreen(ctx),
            Action::ToggleClipMaximized => self.toggle_clip_maximized(ctx),
            Action::OpenUpdates { check } => {
                if self.can_open_updates() {
                    self.settings.open_updates(ctx, check);
                    ctx.request_repaint();
                }
            }
            Action::OpenHelp(dialog) => {
                if self.modal.is_none()
                    && !self.settings.is_open()
                    && !self.operation_modal_active()
                {
                    // The start screen keeps the notes over it (MainWindow.Welcome.cs 43).
                    if self.show_welcome || ctx.embed_viewports() {
                        self.modal = Some(Modal::Help(dialog));
                    } else {
                        dialog.acknowledge(&mut self.settings.current.last_seen_version);
                        workspace_ui::help::Dialog::replace(&mut self.help_window, dialog);
                    }
                    ctx.request_repaint();
                }
            }
            Action::ForgetCustomApprovals => {
                self.browser.saved_devices.distrust(|_| true);
                let session = self.workspace.as_ref().map(|workspace| &workspace.session);
                if self.playback.forget_custom_approvals(session) {
                    self.cancel_freeze();
                    if let Some(export) = &self.export {
                        export.cancel();
                    }
                }
                self.device_editor
                    .receive_custom_notice(Ok(Some(custom_devices::Notice::Forgotten)));
                self.status("Forgot all remembered Custom DSP approvals on this computer.");
            }
            Action::OpenBrowserProject(path) => {
                if self.can_open_browser_project(ctx) && self.path() != Some(path.as_path()) {
                    let known = self.recent.contains(&path);
                    if self.browser.can_open_project(&path, known) {
                        self.request_transition(
                            Transition::BrowserOpen {
                                path,
                                known,
                                reviewed: None,
                            },
                            ctx,
                        );
                    } else {
                        self.error("Could not open project", "The project location changed.");
                    }
                }
            }
            Action::BrowserProject(action) if self.browser_project_controls_available() => {
                use browser::ProjectAction;

                match action {
                    ProjectAction::Open(target) => {
                        if let Err(error) = self.browser_project_target(&target) {
                            self.error("Could not open project", error);
                        } else if !self.path().is_some_and(|path| target.is_at(path)) {
                            self.request_transition(
                                Transition::BrowserOpen {
                                    path: target.path.clone(),
                                    known: false,
                                    reviewed: Some(target),
                                },
                                ctx,
                            );
                        }
                    }
                    ProjectAction::Reveal(target) => {
                        let result = self
                            .browser_project_target(&target)
                            .map_err(str::to_owned)
                            .and_then(|_| file_reveal::reveal_project(&target.path));
                        if let Err(error) = result {
                            self.error("Could not show the project", error);
                        }
                    }
                    ProjectAction::Restore(target) => {
                        let result = self
                            .browser_project_target(&target)
                            .map_err(std::io::Error::other)
                            .and_then(|bundle| {
                                drop(bundle);
                                target.restore()
                            });
                        match result {
                            Ok(()) => {
                                self.browser.project_location_changed(&target.path);
                                self.status(format!("Restored {}.", files::title(&target.path)));
                            }
                            Err(error) => self.error("Could not restore the project", error),
                        }
                    }
                    ProjectAction::Trash(target) => match self.validate_project_trash(&target) {
                        Ok(()) => {
                            self.modal = Some(Modal::TrashBrowserProject(target));
                            ctx.request_repaint();
                        }
                        Err(error) => self.error("Could not move the project to the Trash", error),
                    },
                }
            }
            Action::BrowserProject(_) => {}
            Action::TrashBrowserProject(target) => {
                self.trash_browser_project(target);
            }
            Action::OpenPicker => {
                if self.pending_project_save.is_none()
                    && let Some(path) = files::pick_bundle(
                        self.browser
                            .project_picker_directory()
                            .or_else(|| self.parent()),
                        self.settings.preview().ui_language(),
                    )
                {
                    self.request_transition(Transition::Open(path), ctx);
                }
            }
            Action::Save => {
                self.save_current(ctx);
            }
            Action::SaveVersionWithNote => {
                if !self.settings.current.record_version_history {
                    self.status(
                        self.settings
                            .current
                            .ui_language()
                            .text("Version recording is off."),
                    );
                } else if let Some(workspace) = &self.workspace {
                    self.modal = Some(Modal::VersionNote {
                        stamp: workspace.session.stamp(),
                        value: String::new(),
                        initial_focus: true,
                    });
                }
            }
            Action::SaveAs { version } => {
                self.save_as(ctx, version, None, None);
            }
            Action::Export => {
                if self.export_ready()
                    && let Some(workspace) = &self.workspace
                {
                    self.modal = Some(Modal::Export(workspace_ui::ExportForm::open(
                        workspace,
                        &self.playback,
                    )));
                }
            }
            Action::PasteBounced(stamp, location) => self.paste_bounced(ctx, stamp, location),
            Action::TrackFreeze(stamp, edit, tracks) => {
                self.edit_track_freeze(ctx, stamp, edit, tracks, None);
            }
            Action::ConfirmFlatten(stamp, track) => self.confirm_flatten(ctx, stamp, track),
            Action::ConfirmLegacyFreeze(confirmation) => {
                self.confirm_legacy_freeze(ctx, confirmation)
            }
            Action::CancelFreeze => self.cancel_freeze(),
            Action::CancelExport => {
                if self.after_export.is_none() {
                    self.cancel_export(None);
                }
            }
            Action::OpenMcp => self.mcp.visible = true,
            Action::OpenRemote => self.remote_visible = true,
            Action::OpenAssistant => self.set_assistant_visible(ctx, true),
            Action::ToggleAssistant => self.set_assistant_visible(ctx, !self.assistant_visible()),
            Action::Remote(action) => {
                let running = self.remote.running();
                let session = self.workspace.as_ref().map(|workspace| &workspace.session);
                self.remote
                    .dispatch(action, session, &mut self.settings.current.remote_listener);
                if running && !self.remote.running() {
                    self.tick_remote(ctx, true);
                }
            }
            Action::Assistant(connections::AssistantAction::Guide(anchor)) => {
                self.reveal_manual_anchor(ctx, anchor);
            }
            Action::Assistant(connections::AssistantAction::PollTool) => {
                let recording = self.recording.capturing()
                    || self.parameter_recording_pending()
                    || (self.tempo_recording.write_armed() && self.playback.playing);
                if let Some(workspace) = &mut self.workspace {
                    let meters = self.playback.continuing_meters(&workspace.session);
                    let routing = self
                        .playback
                        .has_graph()
                        .then(|| RoutingEdit::before(&workspace.session));
                    if self.assistant.poll_tool(
                        &mut workspace.session,
                        (&self.scripts, self.scripts_visible),
                        recording,
                        ScriptTransport {
                            playing: self.playback.playing,
                            position_beats: self.playback.beat,
                            loop_record_replace: self.recording.loop_record_replace(),
                            session_selection: None,
                        },
                        meters.as_ref(),
                    ) {
                        let change = Self::classify_edit(routing, &workspace.session);
                        self.revision_changed_for_graph(ctx, change);
                    }
                }
            }
            Action::Assistant(action) => {
                let session = self
                    .workspace
                    .as_mut()
                    .map(|workspace| &mut workspace.session);
                if self
                    .assistant
                    .dispatch(action, session, self.recording.capturing())
                {
                    self.revision_changed(ctx);
                }
            }
            Action::StartMcp => self.start_mcp(ctx),
            Action::StopMcp => {
                self.stop_mcp();
                self.mcp.error = None;
                if let Some(listener) = &mut self.settings.current.mcp_listener {
                    listener.keep_on = None;
                }
                self.status("Local MCP server stopped");
            }
            Action::LocateClip(stamp, location) => {
                let Some(workspace) = &self.workspace else {
                    return;
                };
                if stamp != workspace.session.stamp() {
                    return;
                }
                let document = workspace.session.document();
                let reference = match &location {
                    file_reveal::ClipLocation::Browser(reference)
                    | file_reveal::ClipLocation::FileManager(reference) => reference,
                };
                let path = document.resolve_sample(reference).or_else(|error| {
                    self.browser
                        .origin_paths()
                        .resolve(reference)
                        .ok_or_else(|| error.to_string())
                });
                let result = match location {
                    file_reveal::ClipLocation::Browser(_) => path
                        .and_then(|path| self.browser.locate_clip_file(path))
                        .map(|()| {
                            self.clip_maximized = false;
                            self.browser_visible = true;
                            ctx.request_repaint();
                        }),
                    file_reveal::ClipLocation::FileManager(_) => {
                        path.and_then(|path| file_reveal::reveal(&path))
                    }
                };
                if let Err(error) = result {
                    self.status(error);
                }
            }
            Action::ImportAudio => {
                self.clip_maximized = false;
                self.browser_visible = true;
                self.browser.request_import();
            }
            Action::ImportMosaic => {
                if let Some(workspace) = &self.workspace {
                    self.mosaic_import.choose_local(workspace.session.stamp());
                }
            }
            Action::ImportAt {
                drop,
                stamp,
                target,
            } => match (drop, target) {
                (
                    browser::AudioDrop::Clip(source),
                    ndms_session::AudioImportTarget::Session { track, scene, beat },
                ) => browser::ClipSampleDrop {
                    source,
                    target: ndms_session::PreparedSampleTarget::SessionAudioSlot {
                        track,
                        scene,
                        beat,
                    },
                }
                .enqueue(ctx),
                (browser::AudioDrop::Factory(source), target) => source.import(ctx, target),
                (drop, target) => self.browser.request_drop(drop, stamp, target),
            },
            Action::ImportMidi(stamp, target, drop) => {
                self.begin_midi_drop(ctx, stamp, target, drop);
            }
            Action::OpenClipEditor => {
                self.editor_visible = true;
                self.devices_detail_visible = false;
                if let Some(workspace) = &mut self.workspace {
                    workspace.editor.select_detail_tab(false);
                }
            }
            Action::ShowSelectionDetail(detail) => self.show_selection_detail(detail, ctx),
            Action::ClipEdit(stamp, edit) => {
                if !self.arrangement_visible() || self.waits_for_locked_take() {
                    return;
                }
                let Some(workspace) = &mut self.workspace else {
                    return;
                };
                if workspace.session.stamp() != stamp {
                    return;
                }
                match workspace.arrangement.edit_selection(
                    &workspace.session,
                    &workspace.song,
                    self.playback.beat,
                    edit,
                ) {
                    Ok(commands) if commands.is_empty() => ctx.request_repaint(),
                    Ok(commands) => self.dispatch(Action::PanelCommands(stamp, commands), ctx),
                    Err(reason) => self.status(reason),
                }
            }
            Action::ClipClipboard(action) => {
                let Some(workspace) = &mut self.workspace else {
                    return;
                };
                match workspace.arrangement.clipboard_commands(
                    &workspace.session,
                    &workspace.song,
                    self.playback.beat,
                    action,
                ) {
                    Ok(commands) if commands.is_empty() => {
                        self.status(self.settings.current.ui_language().text("Clip copied"))
                    }
                    Ok(commands) => self.dispatch(Action::Commands(commands), ctx),
                    Err(error) => self.status(self.settings.current.ui_language().text(error)),
                }
            }
            Action::SessionEdit(stamp, id) => {
                let Some(workspace) = self
                    .workspace
                    .as_mut()
                    .filter(|workspace| workspace.session.stamp() == stamp)
                else {
                    return;
                };
                match self.studio.edit_selection(
                    &workspace.session,
                    &mut workspace.arrangement.clipboard,
                    id,
                    self.playback.beat,
                ) {
                    Ok(commands) if !commands.is_empty() => {
                        self.dispatch(Action::PanelCommands(stamp, commands), ctx)
                    }
                    Ok(_) if id != settings::Shortcut::Rename => {
                        self.status(self.settings.current.ui_language().text("Clip copied"))
                    }
                    Ok(_) => ctx.request_repaint(),
                    Err(reason) => self.status(self.settings.current.ui_language().text(reason)),
                }
            }
            Action::TrackEdit(stamp, edit, tracks) => {
                self.edit_arrangement_tracks(ctx, stamp, edit, &tracks);
            }
            Action::ConsolidateClips => self.begin_consolidation(ctx),
            Action::AnalyzeAudioClip(stamp, track, index, kind) => {
                self.begin_clip_analysis(ctx, stamp, track, index, kind);
            }
            #[cfg(any(
                target_os = "macos",
                all(
                    any(windows, target_os = "linux"),
                    any(target_arch = "x86_64", target_arch = "aarch64")
                )
            ))]
            Action::RackHosted(request, binary) => self.set_rack_hosted(ctx, request, binary),
            Action::HostedApproval {
                approval,
                processing,
            } => {
                use devices_editor::HostedProcessing;
                if processing != HostedProcessing::Allow
                    && (self.device_editing_blocked()
                        || self.strata_busy()
                        || self.recording.busy()
                        || self.recording.holds_transport())
                {
                    self.status(
                        "Finish recording or the current edit before changing plug-in processing.",
                    );
                    return;
                }
                if let Some(workspace) = &self.workspace {
                    #[cfg(any(
                        target_os = "macos",
                        all(
                            any(windows, target_os = "linux"),
                            any(target_arch = "x86_64", target_arch = "aarch64")
                        )
                    ))]
                    if processing == HostedProcessing::Revoke {
                        self.cancel_freeze();
                        if self
                            .playback
                            .revoke_track_hosted(&workspace.session, &approval)
                        {
                            self.finish_revoked_output(
                                ctx,
                                "Plug-in approval revoked. Audio output stopped.",
                            );
                        }
                        ctx.request_repaint();
                        return;
                    }
                    let plugin = approval.plugin_id;
                    match self
                        .playback
                        .approve_hosted(&workspace.session, approval.clone())
                    {
                        Ok(()) => {
                            if let Some(job) = &self.freeze {
                                job.cancel();
                            }
                            self.device_editor.confirm_hosted_processing(&approval);
                            if processing == HostedProcessing::AllowAndEnable {
                                self.edit(ctx, |session| {
                                    session.apply_manual(
                                        approval.stamp,
                                        &[Command::SetDeviceBypass {
                                            device: approval.device,
                                            bypassed: false,
                                        }],
                                    )
                                });
                            } else {
                                self.playback.hosted_approved(ctx, &workspace.session);
                                self.status(format!("Plug-in approved for this session: {plugin}"));
                            }
                        }
                        Err(error) => self.error("Could not approve plug-in playback", error),
                    }
                }
            }
            #[cfg(any(
                target_os = "macos",
                all(
                    any(windows, target_os = "linux"),
                    any(target_arch = "x86_64", target_arch = "aarch64")
                )
            ))]
            Action::MasterHostedLoad {
                stamp,
                slot,
                plugin,
                action,
            } => {
                if let Some(workspace) = &self.workspace {
                    self.playback.master_hosted_load_action(
                        ctx,
                        &workspace.session,
                        stamp,
                        slot,
                        plugin,
                        action,
                    );
                }
            }
            #[cfg(any(
                target_os = "macos",
                all(
                    any(windows, target_os = "linux"),
                    any(target_arch = "x86_64", target_arch = "aarch64")
                )
            ))]
            Action::MasterHostedApproval {
                stamp,
                slot,
                plugin,
                enabled,
            } => {
                if self.recording.busy() || (!enabled && self.recording.holds_transport()) {
                    self.status("Finish recording before changing master plug-in approval.");
                    return;
                }
                if let Some(workspace) = &self.workspace {
                    let binary = self.device_editor.master_effect_approval(plugin);
                    let result = self.playback.set_master_hosted(
                        &workspace.session,
                        stamp,
                        slot,
                        plugin,
                        binary,
                        enabled,
                    );
                    match result {
                        Ok(released_output) => {
                            self.cancel_freeze();
                            if enabled {
                                self.playback.hosted_approved(ctx, &workspace.session);
                            } else if released_output {
                                self.finish_revoked_output(
                                    ctx,
                                    "Master plug-in approval revoked. Audio output stopped.",
                                );
                            }
                        }
                        Err(error) => self.error("Could not change master plug-in approval", error),
                    }
                }
            }
            Action::Studio(action) => {
                match action {
                    studio::StudioPlayback::StopAll
                    | studio::StudioPlayback::ReturnToArrangement => self.stop_slot_capture(None),
                    studio::StudioPlayback::StopSlot(track) => self.stop_slot_capture(Some(track)),
                    _ => (),
                }
                let ready = self.export.is_none()
                    && self.freeze.is_none()
                    && (self.play_ready()
                        || self
                            .workspace
                            .as_ref()
                            .is_some_and(|workspace| workspace.assets.validation.is_none()));
                if let Some(workspace) = &self.workspace
                    && let Err(error) =
                        self.playback
                            .launch_session(ctx, &workspace.session, action, ready)
                {
                    self.error("Session playback request failed", error);
                }
            }
            Action::Recording(action) => {
                self.recording_action(action, ctx);
                self.assistant
                    .sync_manual_search(self.recording.capturing());
            }
            Action::OpenScripts => self.scripts_visible = true,
            Action::Grid(id, host) => self.step_grid(ctx, host, id),
            Action::WindowCommand(id) => self.window_command(id, ctx),
            Action::RollCommand(stamp, clip, id) => {
                if self.waits_for_locked_take() || self.roll_target() != Some((stamp, clip)) {
                    return;
                }
                let Some((open, ws)) = self.roll_clip().zip(self.workspace.as_mut()) else {
                    return;
                };
                let result = ws.editor.roll_command(&ws.session, &ws.song, open, id);
                let stamp = if id == settings::Shortcut::RollQuantize && result.is_ok() {
                    if !self.finish_note_placement(ctx) {
                        return;
                    }
                    let Some(ws) = &self.workspace else { return };
                    ws.session.stamp()
                } else {
                    stamp
                };
                match result {
                    Ok(commands)
                        if commands.is_empty() && id == settings::Shortcut::RollQuantize =>
                    {
                        self.status("No selected notes need quantizing.")
                    }
                    Ok(commands) if commands.is_empty() => self.show_roll_clip(ctx),
                    Ok(commands) => self.dispatch(Action::PanelCommands(stamp, commands), ctx),
                    Err(reason) => self.status(reason),
                }
            }
            Action::OpenPaletteSettings(page, host) => self.open_palette_settings(page, host, ctx),
            Action::ShowWorkspaceView(view) => self.show_workspace_view(view, ctx),
            Action::MoveSession(step) => self.move_session_selection(step, ctx),
            Action::RunPaletteCommand(command, stamp, host) => {
                self.run_palette_command(command, stamp, host, ctx);
            }
            Action::ImportCustomDevice => self.browser.request_device_import(),
            Action::ImportPreset => self.browser.request_preset_import(),
            Action::TogglePalette => self.toggle_palette(ctx),
            Action::InsertPaletteItem(insert) => self.insert_palette_item(insert, ctx),
            Action::NavigatePaletteTrack(generation, track, devices) => {
                self.navigate_palette_track(generation, track, devices, ctx);
            }
            Action::AddBrowserModulator(insert) => {
                if self.view != View::Modular
                    || self.show_welcome
                    || self.device_editing_blocked()
                    || self.recording.busy()
                    || self.pending_project_save.is_some()
                    || !self.workspace.as_ref().is_some_and(|workspace| {
                        workspace.modular_track() == Some(insert.track)
                            && workspace.session.stamp() == insert.stamp
                    })
                {
                    return;
                }
                let track = insert.track;
                let position = self
                    .studio
                    .palette_canvas_position(ctx, insert.stamp, Some(track));
                let mut id = None;
                self.edit(ctx, |session| {
                    id = Some(session.add_modulator(insert.stamp, track, insert.kind)?);
                    Ok(session.stamp())
                });
                if let Some(id) = id {
                    self.studio.reveal_palette_modulator(track, id, position);
                    self.palette_usage
                        .record(palette::UsageKey::Modular(insert.kind), false);
                    ctx.request_repaint();
                }
            }
            Action::BrowserHistory(choice) => self.apply_docked_history(ctx, choice),
            Action::AddPaletteModulator(stamp, track, kind, keep_open) => {
                self.add_palette_modulator(stamp, track, kind, keep_open, ctx);
            }
            Action::UndoPaletteItem(stamp) => self.undo_palette_item(stamp, ctx),
            Action::ToggleClipTrackMode => {
                self.settings.current.clip_panel.track_mode =
                    !self.settings.current.clip_panel.track_mode;
                if let Some(workspace) = &mut self.workspace {
                    workspace.editor.tool_clips.clear();
                    workspace.editor.cancel_gestures();
                }
                ctx.request_repaint();
            }
            Action::OpenPaletteTransform(stamp, clip, name) => {
                self.open_palette_transform(stamp, clip, name, ctx);
            }
            Action::AudioEnvelopeCommand(target, command) => {
                self.open_envelope_command(target, command, ctx);
            }
            Action::RunPaletteTool(action) => {
                let reads = self.reading_tool(&action);
                if self.palette_available() && (reads.is_some() || !self.waits_for_recording()) {
                    self.scripts_visible = true;
                    let id = egui::Id::new("Scripts").with("collapsing");
                    let mut state =
                        egui::collapsing_header::CollapsingState::load_with_default_open(
                            ctx, id, true,
                        );
                    state.set_open(true);
                    state.store(ctx);
                    self.dispatch(Action::Script(action), ctx);
                    if let Some(title) = reads.filter(|_| self.recording.capturing()) {
                        self.follow_tool_during_take(title);
                    }
                }
            }
            Action::Script(action) => {
                if self.recording.capturing() && self.reading_tool(&action).is_none() {
                    if self.script_recorder_interaction_available() {
                        self.dispatch_active_recorder(&action, ctx);
                    }
                    return;
                }
                use ndms_scripts::ScriptSessionSelection;
                let confirmation_allowed = self.script_confirmation_allowed();
                if !confirmation_allowed && self.scripts.discard_busy_multisample(&action) {
                    return;
                }
                let confirming_history = self.scripts.confirming_history(&action);
                if confirming_history {
                    if !confirmation_allowed || self.uncommitted_moves() || self.strata_busy() {
                        self.scripts.discard_history();
                        return;
                    }
                    self.assistant.cancel_turn();
                }
                if self.resolve_script_version_copy(
                    &action,
                    ctx,
                    confirmation_allowed,
                    files::choose_destination,
                ) {
                    return;
                }
                if let Some(workspace) = &mut self.workspace
                    && let Some(applied) = self.scripts.resolve_annotation(
                        &action,
                        &mut workspace.session,
                        ctx,
                        confirmation_allowed,
                        workspace.working_copy.as_mut(),
                    )
                {
                    if applied {
                        self.invalidate_history_views();
                    }
                    return;
                }
                self.sync_script_views();
                if self.resolve_script_host(&action, ctx, confirmation_allowed) {
                    return;
                }
                if self.resolve_script_theme(&action, ctx, confirmation_allowed) {
                    return;
                }
                #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
                let controller_allowed = self.scripts_visible && self.script_controller_idle();
                #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
                if self.scripts.confirming_midi_controller(&action) {
                    if let Some(workspace) = &mut self.workspace {
                        let track = workspace.selected_track();
                        self.scripts.resolve_midi_controller(
                            &action,
                            &mut workspace.session,
                            ctx,
                            controller_allowed,
                            |session, scope, request| {
                                let focus = if let Some(direction) =
                                    self.mcp.host.controllers.confirm_script_controller(
                                        &mut self.midi_monitor,
                                        session,
                                        scope,
                                        request,
                                    )? {
                                    let current = track.and_then(|track| {
                                        self.device_editor.hardware_focus_name(session, track)
                                    });
                                    if scope.focus.is_none()
                                        || scope.focus != current.map(|(id, _)| id)
                                    {
                                        return Err(ndms_scripts::ScriptError::Input(
                                            "Controller focus changed before confirmation",
                                        ));
                                    }
                                    Some(self.device_editor.controller_focus(
                                        session,
                                        track,
                                        Some(direction),
                                    ))
                                } else {
                                    None
                                };
                                Ok(self.mcp.host.controllers.script_controller_result(
                                    &mut self.midi_monitor,
                                    session,
                                    request,
                                    focus,
                                ))
                            },
                        );
                    }
                    return;
                }
                if let Some(ndms_scripts::PlaybackAction::Recorder(request)) =
                    self.scripts.confirming_transport(&action)
                {
                    let allowed = self.script_confirmation_available()
                        && self.script_playback_allowed(matches!(
                            request,
                            ndms_scripts::RecorderCommand::Stop {}
                                | ndms_scripts::RecorderCommand::StopSlot { .. }
                        ));
                    self.resolve_script_recorder(&action, ctx, allowed);
                    return;
                }
                if let Some(request) = self.scripts.confirming_transport(&action) {
                    let allowed = confirmation_allowed
                        && self.script_playback_allowed(matches!(
                            request,
                            ndms_scripts::PlaybackAction::Transport(TransportCommand::Stop)
                        ));
                    self.resolve_script_transport(&action, ctx, allowed);
                    return;
                }
                let recorder = (self.script_confirmation_available()
                    && self.script_playback_allowed(true))
                .then(|| self.script_recorder_snapshot());
                if let Some(workspace) = &mut self.workspace {
                    let selected = (self.view == View::Session)
                        .then(|| self.studio.session_selection(&workspace.session))
                        .flatten();
                    let session_selection = Some(match selected {
                        Some(studio::SessionSelection::Scene(scene)) => {
                            ScriptSessionSelection::Scene(scene)
                        }
                        Some(studio::SessionSelection::Slot { track, scene }) => {
                            ScriptSessionSelection::Slot { track, scene }
                        }
                        None => ScriptSessionSelection::None,
                    });
                    let can_capture = !self.recording.busy()
                        && action.requested_source().is_none_or(|device| {
                            self.device_editor.selected_for_script(workspace) == Some(device)
                        });
                    if !can_capture && action.requested_source().is_some() {
                        self.error(
                            "Could not share the device",
                            "Review the selected device again before sharing.",
                        );
                        return;
                    }
                    let track = workspace.selected_track();
                    let before = (confirming_history && self.playback.has_graph())
                        .then(|| RoutingEdit::before(&workspace.session));
                    self.scripts.record_version_history =
                        self.settings.current.record_version_history;
                    self.scripts.session_runtime = self
                        .playback
                        .session_view(&workspace.session)
                        .map(|mut view| {
                            self.recording
                                .share_slot_capture(&workspace.session, &mut view);
                            view
                        });
                    if self.scripts.dispatch_local(
                        action,
                        &mut workspace.session,
                        ctx,
                        ScriptTransport {
                            playing: self.playback.playing,
                            position_beats: self.playback.beat,
                            loop_record_replace: self.recording.loop_record_replace(),
                            session_selection,
                        },
                        can_capture.then_some((&mut self.playback, &mut self.script_scene_capture)),
                        |session| {
                            #[cfg(any(
                                target_os = "macos",
                                target_os = "linux",
                                target_os = "windows"
                            ))]
                            let controllers = self.mcp.host.controllers.script_snapshot(
                                &mut self.midi_monitor,
                                session,
                                || self.device_editor.controller_focus(session, track, None),
                            );
                            #[cfg(not(any(
                                target_os = "macos",
                                target_os = "linux",
                                target_os = "windows"
                            )))]
                            let controllers = None;
                            #[cfg(any(
                                target_os = "macos",
                                target_os = "linux",
                                target_os = "windows"
                            ))]
                            let controls = controller_allowed
                                .then(|| {
                                    let mut run = self
                                        .mcp
                                        .host
                                        .controllers
                                        .controller_run(&self.midi_monitor, session)?;
                                    run.focus = track
                                        .and_then(|track| {
                                            self.device_editor.hardware_focus_name(session, track)
                                        })
                                        .map(|(id, _)| id);
                                    Some(run)
                                })
                                .flatten();
                            #[cfg(not(any(
                                target_os = "macos",
                                target_os = "linux",
                                target_os = "windows"
                            )))]
                            let controls = None;
                            (
                                self.mcp
                                    .server
                                    .as_ref()
                                    .and_then(|server| server.script_appearance_publication()),
                                self.mcp.server.as_ref().and_then(|server| {
                                    server.script_live_with_controllers(session, controllers)
                                }),
                                controls,
                                recorder,
                            )
                        },
                    ) {
                        let change = Self::classify_edit(before, &workspace.session);
                        self.revision_changed_for_graph(ctx, change);
                    }
                }
            }
            Action::PlayStop | Action::PlayPause => {
                if self.playback.cancel_mapped_session() {
                    return;
                }
                if self.playback.playing {
                    self.finish_transport_automation(ctx);
                    if let (Action::PlayPause, Some(workspace)) = (&action, &self.workspace) {
                        self.playback.pause(&workspace.song.tempo);
                    } else {
                        self.playback.stop();
                    }
                } else if self.play_ready()
                    && let Some(workspace) = &self.workspace
                    && let Err(error) = self.playback.play(
                        ctx,
                        &workspace.session,
                        &workspace.song.tempo,
                        workspace.end_beat(),
                    )
                {
                    self.error("Could not start playback", error);
                }
            }
            Action::ToggleFollowPlayhead => {
                if let Some(workspace) = &mut self.workspace {
                    workspace.arrangement.toggle_follow();
                    ctx.request_repaint();
                }
            }
            Action::ShowPlayhead => {
                if self.arrangement_visible()
                    && let Some(workspace) = &mut self.workspace
                {
                    workspace.arrangement.show_playhead();
                    ctx.request_repaint();
                }
            }
            Action::Stop => {
                self.finish_transport_automation(ctx);
                if self.playback.playing {
                    self.playback.stop();
                } else {
                    // A second press rewinds (TransportViewModel.cs:327).
                    self.playback.stop_at(0.0);
                }
            }
            Action::Seek(beat) => {
                if self.finish_parameter_recording(ctx) && self.workspace.is_some() {
                    self.playback.seek(beat);
                }
            }
            Action::Undo => {
                self.assistant.cancel_turn();
                // A held control keeps writing into the take that is running.
                if self.parameter_recording_pending() && !self.recording.capturing() {
                    let before = self.workspace.as_ref().map(|ws| ws.session.stamp());
                    if !self.finish_parameter_recording(ctx) {
                        return;
                    }
                    if self.workspace.as_ref().map(|ws| ws.session.stamp()) == before {
                        return;
                    }
                } else if self.device_editor.has_live_moves() {
                    self.device_editor.undo_live_moves();
                    ctx.request_repaint();
                    return;
                }
                self.step_history(ctx, false);
            }
            Action::Redo => {
                self.assistant.cancel_turn();
                if self.parameter_recording_pending() && !self.recording.capturing() {
                    self.status("Finish the automation recording before redoing a project edit.");
                    return;
                }
                if self.device_editor.has_live_moves() {
                    self.status("Wait for the plug-in control move to finish and retry.");
                    return;
                }
                self.step_history(ctx, true);
            }
            Action::AddTrack(stamp, add) => {
                let Some(workspace) = &self.workspace else {
                    return;
                };
                if workspace.session.stamp() != stamp {
                    self.status("The project changed before the track could be added.");
                    return;
                }
                use arrangement::add_track::{self, NewTrack, StartingInstrument};
                if add.kind == NewTrack::RHYTHM {
                    use browser::device_drop::{RHYTHM, Source, Target};
                    // The kit is prepared off the UI thread and comes with the track in one edit.
                    Source::Builtin(ndms_session::DeviceKind::Instrument, RHYTHM).queue(
                        ctx,
                        stamp,
                        Target::AddTrack(add),
                    );
                    return;
                }
                let starting = self.settings.current.starting_instrument;
                let result = add_track::commands(&workspace.session, add, starting, |id| {
                    self.settings
                        .current
                        .plugin_visibility
                        .enabled(id)
                        .then(|| {
                            self.device_editor
                                .approved_instrument_name(stamp.generation, id)
                        })
                        .flatten()
                });
                let (track, commands) = match result {
                    Ok(result) => result,
                    Err(error) => {
                        self.error("Could not add track", error);
                        return;
                    }
                };
                self.edit_device_commands(ctx, Some(stamp), &commands, false);
                if let Some(workspace) = &mut self.workspace
                    && workspace.session.track_index(track).is_some()
                {
                    workspace.arrangement.select_added_track(track);
                    if add.kind == NewTrack::Default && starting == StartingInstrument::None {
                        let text = "Empty instrument track. Drop or pick an instrument.";
                        self.status(self.settings.current.ui_language().text(text));
                    }
                }
            }
            Action::ToggleTempoRecording => {
                if !self.recording.busy() && self.modal.is_none() && !self.settings.is_open() {
                    if !self.tempo_recording.transport_armed {
                        if self.tempo_recording.armed && !self.finish_parameter_recording(ctx) {
                            return;
                        }
                        self.tempo_recording.cancel();
                    }
                    self.tempo_recording.toggle_independent();
                    ctx.request_repaint();
                }
            }
            Action::TempoGesture(stamp, gesture) => {
                self.tempo_gesture(stamp, gesture, ctx);
            }
            Action::TempoField(edit) => {
                if let Some((stamp, gesture)) = edit.resolve(self, ctx) {
                    self.tempo_gesture(stamp, Some(gesture), ctx);
                }
            }
            Action::TapTempo(time) => {
                if !self.can_tap_tempo() {
                    return;
                }
                if time >= self.tap_tempo_until {
                    self.tap_tempo.reset();
                }
                self.tap_tempo_until = time + 3.0;
                let bpm = self.tap_tempo.tap(time * 1000.0);
                ctx.request_repaint();
                if let Some(bpm) = bpm {
                    self.set_tapped_tempo(bpm, ctx);
                }
            }
            Action::ToggleMetronome => {
                if !self.waits_for_locked_take() {
                    self.edit(ctx, |session| {
                        let enabled = session.document().manifest()["transport"]["metronomeOn"]
                            .as_bool()
                            .unwrap_or(false);
                        session.apply_manual(
                            session.stamp(),
                            &[Command::SetMetronome { enabled: !enabled }],
                        )
                    });
                }
            }
            Action::MetronomePreset { stamp, bar, preset } => {
                let mut applied = false;
                self.edit(ctx, |session| {
                    let result = session.apply_manual(stamp, &[preset.command(bar)]);
                    applied = result.is_ok();
                    result
                });
                if applied {
                    self.metronome.load_preset_sounds(ctx, preset);
                }
            }
            Action::Commands(commands) => {
                if !commands.is_empty() {
                    self.edit_device_commands(ctx, None, &commands, true);
                }
            }
            Action::ControllerCommands(mut commands) => {
                // Remembering a MIDI binding never grants permission to change a
                // custom program. Check again at dispatch, including after reopen.
                commands.retain(|command| {
                    let session = self.workspace.as_ref().map(|w| &w.session);
                    let playback = &self.playback;
                    if let Some((rack, control, _)) = command.custom_rack_parameter() {
                        return session.is_some_and(|session| {
                            playback.allows_custom_rack_controller_parameter(session, rack, control)
                        });
                    }
                    match *command {
                        Command::SetCustomDeviceParameter {
                            device,
                            parameter_id,
                            ..
                        } => session.is_some_and(|session| {
                            playback.allows_custom_controller_parameter(
                                session,
                                device,
                                parameter_id,
                            )
                        }),
                        _ => true,
                    }
                });
                self.follow_controller(&commands, ctx);
                let commands = self.controller_parameter_commands(commands);
                if !commands.is_empty() {
                    self.edit_device_commands(ctx, None, &commands, true);
                }
            }
            Action::BrowserDeviceDrop(request, confirmed) => {
                self.browser_device_drop(ctx, request, confirmed);
            }
            Action::CommitArticulation(pending) => self.commit_articulation(ctx, pending),
            Action::PanelCommands(stamp, mut commands) => {
                if !commands.is_empty() {
                    if let Some(workspace) = &self.workspace
                        && workspace.session.stamp() == stamp
                    {
                        workspace.arrangement.extend_editor_split(
                            &workspace.session,
                            &workspace.song,
                            &workspace.assets,
                            &mut commands,
                        );
                    }
                    for command in &mut commands {
                        if let Command::SplitAudioClip { clip, split_frame } = *command {
                            *command = Command::SplitAudioClipInEditor {
                                clip,
                                split_frame,
                                fade_at_cut: self.settings.current.fade_audio_on_split,
                            };
                        }
                        if let Command::SplitAudioClipAtBeat { fade_at_cut, .. } = command {
                            *fade_at_cut = self.settings.current.fade_audio_on_split;
                        }
                    }
                    let accepted = self
                        .record_parameter_release(Some(stamp), &commands, ctx)
                        .unwrap_or_else(|| {
                            self.edit_device_commands(ctx, Some(stamp), &commands, true)
                        });
                    if accepted && let Some(workspace) = &mut self.workspace {
                        use ndms_session::AutomationTarget;
                        for command in &commands {
                            let target = match *command {
                                Command::SetVolume { track, .. } => {
                                    AutomationTarget::Volume { track }
                                }
                                Command::SetPan { track, .. } => AutomationTarget::Pan { track },
                                Command::SetMasterVolume { .. } => AutomationTarget::MasterVolume,
                                Command::SetMasterPan { .. } => AutomationTarget::MasterPan,
                                Command::SetDeviceParameter { device, index, .. } => {
                                    AutomationTarget::Device {
                                        device,
                                        param: index,
                                    }
                                }
                                _ => continue,
                            };
                            if workspace.arrangement.follow_automation_control(
                                &workspace.session,
                                &workspace.song,
                                target,
                            ) {
                                ctx.request_repaint();
                            }
                        }
                        workspace
                            .arrangement
                            .clipboard
                            .follow_moved_slot(&workspace.session, &commands);
                        if let Some(track) = self.studio.keep_selection_after_edit(
                            stamp,
                            &workspace.session,
                            &commands,
                        ) {
                            workspace.arrangement.select(track);
                            workspace.editor.cancel_gestures();
                        }
                        self.device_editor.finish_child_window_edit(
                            &workspace.session,
                            stamp,
                            &commands,
                        );
                    }
                    if accepted
                        && let Some(workspace) = &self.workspace
                        && workspace.session.stamp() != stamp
                        && let Some(message) =
                            arrangement::automation_notice(&workspace.session, &commands)
                    {
                        self.status(message);
                    }
                    let transferred = match &commands[..] {
                        [Command::PasteClipsToSession { clips, .. }] => Some(match clips.len() {
                            1 => (1, "Pasted 1 clip from the Arrangement"),
                            count => (count, "Pasted {count} clips from the Arrangement"),
                        }),
                        [Command::PasteSessionSlots { slots, .. }]
                            if self.view == View::Session =>
                        {
                            Some(match slots.len() {
                                1 => (1, "Copied 1 clip to the Arrangement"),
                                count => (count, "Copied {count} clips to the Arrangement"),
                            })
                        }
                        _ => None,
                    };
                    if accepted && let Some((count, text)) = transferred {
                        let text = self.settings.current.ui_language().text(text);
                        self.status(text.replace("{count}", &count.to_string()));
                    }
                    if !accepted {
                        self.reject_duplicate(&commands);
                    } else if let [Command::GroupReservedTracks { reservation, .. }] =
                        commands.as_slice()
                        && let Some(workspace) = &mut self.workspace
                    {
                        workspace.arrangement.select_added_track(reservation.id());
                    } else if let Some(Command::MoveDeviceToTrack { track, .. } | Command::TransferDeviceCard { track, .. }) = commands.last()
                        && commands.iter().all(|command| {
                            matches!(command, Command::MoveDeviceToTrack { track: target, .. } | Command::TransferDeviceCard { track: target, .. } if target == track)
                        })
                        && let Some(workspace) = &mut self.workspace
                    {
                        if *track == TrackId::MASTER {
                            workspace.arrangement.select_master();
                            self.show_devices_detail();
                        } else {
                            workspace.arrangement.select(*track);
                            self.show_selection_detail(arrangement::SelectionDetail::Open, ctx);
                        }
                    }
                }
            }
            Action::DeviceEditorEdit(edit) => {
                let mut accepted = false;
                let mut picture_error = None;
                self.edit(ctx, |session| {
                    let result = edit.apply(session).or_else(|error| {
                        // The native editor has closed. Keep its valid settings if only the picture failed to stage.
                        if matches!(error, ndms_session::SessionError::Project(_))
                            && let devices_editor::DeviceEditorEdit::HostedState {
                                commands,
                                plugin,
                                changed,
                            } = &edit
                            && let [state, Command::SetHostedPluginPreview { .. }] = &commands[..]
                        {
                            let stamp = session.apply_manual_hosted_state(
                                session.stamp(),
                                state,
                                *plugin,
                                changed,
                            )?;
                            picture_error = Some(error);
                            Ok(stamp)
                        } else {
                            Err(error)
                        }
                    });
                    accepted = result.is_ok();
                    result
                });
                if accepted {
                    self.device_editor.finish_edit(edit);
                }
                if let Some(error) = picture_error {
                    self.error("Plug-in settings applied without the card picture", error);
                }
            }
            Action::ArrangementCommand(command) => command.run(self, ctx),
            Action::ArrangementNotice(message) => {
                if !self.notice.as_ref().is_some_and(|n| n.error) {
                    self.status(message);
                }
            }
            Action::ToggleAutomationMode => {
                if let Some(workspace) = &mut self.workspace {
                    workspace
                        .arrangement
                        .set_automation_mode(!workspace.arrangement.automation_mode);
                    ctx.request_repaint();
                }
            }
            Action::ControlAutomation(stamp, request) => {
                use control_automation::Request;
                match request {
                    Request::Show(track, target) => {
                        if let Some(workspace) = &mut self.workspace
                            && workspace.session.stamp() == stamp
                            && workspace.arrangement.reveal_automation_control(
                                &workspace.session,
                                &workspace.song,
                                track,
                                target,
                            )
                        {
                            self.view = View::Arrangement;
                            self.clip_maximized = false;
                            ctx.request_repaint();
                        }
                    }
                    Request::ShowHosted(focus) => {
                        if let Some(workspace) = &mut self.workspace
                            && workspace
                                .arrangement
                                .reveal_hosted_control(&workspace.session, focus)
                        {
                            self.view = View::Arrangement;
                            self.clip_maximized = false;
                            ctx.request_repaint();
                        }
                    }
                    Request::Follow(target) => {
                        if let Some(workspace) = &mut self.workspace
                            && workspace.session.stamp() == stamp
                            && workspace.arrangement.follow_automation_control(
                                &workspace.session,
                                &workspace.song,
                                target,
                            )
                        {
                            ctx.request_repaint();
                        }
                    }
                    Request::Resume(track, index) => self.edit(ctx, |session| {
                        session.reenable_automation(stamp, track, Some(index))?;
                        Ok(session.stamp())
                    }),
                    Request::Reset(command) => {
                        let commands = [command];
                        if self
                            .record_parameter_release(Some(stamp), &commands, ctx)
                            .is_none()
                        {
                            self.edit_device_commands(ctx, Some(stamp), &commands, true);
                        }
                    }
                    Request::Delete(command) => {
                        self.edit_device_commands(ctx, Some(stamp), &[command], false);
                    }
                }
            }
            Action::ReenableAutomation => {
                self.edit(ctx, |session| {
                    session.reenable_all_automation(session.stamp())
                });
            }
            Action::SelectTrack(track) => {
                if let Some(workspace) = &mut self.workspace
                    && workspace.session.track_index(track).is_some()
                {
                    // A filled slot on the track that is already selected brings back its own
                    // editor (DetailDecision.cs 34-50).
                    let slot = self.view == View::Session
                        && workspace.selected_track() == Some(track)
                        && self
                            .studio
                            .selected_clip_slot(&workspace.session)
                            .is_some_and(|(selected, _)| selected == track);
                    workspace.arrangement.select(track);
                    if self.view == View::Session && self.studio.follow_track(Some(track)) {
                        workspace.editor.cancel_gestures();
                        ctx.request_repaint();
                    }
                    self.show_selection_detail(arrangement::SelectionDetail::Follow, ctx);
                    self.detail_reopens_clip |= slot;
                }
            }
            Action::EditCustomScript(stamp, device) => {
                if !self.device_editing_blocked()
                    && let Some(ws) = &self.workspace
                    && ws.session.stamp() == stamp
                    && self.device_editor.script_target(ws) == Some(device)
                {
                    self.device_editor.edit_script(ctx, stamp, device);
                }
            }
            Action::ReviewCustomDevice(stamp, target) => {
                if let Some(workspace) = &mut self.workspace
                    && workspace.session.stamp() == stamp
                {
                    workspace_ui::review_custom_source(ctx, &workspace.session, &target);
                    if let Some(device) = target.location.track_card()
                        && self.device_editor.reveal_from_mixer(
                            &workspace.session,
                            device.track,
                            Some(device.id),
                            false,
                        )
                    {
                        workspace.arrangement.select(device.track);
                        self.show_selection_detail(arrangement::SelectionDetail::Open, ctx);
                    }
                }
            }
            Action::MasterCustomDevice(action) => {
                if !self.device_editing_blocked() {
                    if let Err(error) = self.apply_custom_device_action(action, ctx) {
                        self.status(error);
                    }
                    ctx.request_repaint();
                }
            }
            Action::OpenMixerDevices(generation, track, device) => {
                let open_native = !self.device_editing_blocked();
                if let Some(workspace) = &mut self.workspace
                    && workspace.session.stamp().generation == generation
                    && self.device_editor.reveal_from_mixer(
                        &workspace.session,
                        track,
                        device,
                        open_native,
                    )
                {
                    workspace.arrangement.select(track);
                    if self.view == View::Session && self.studio.follow_track(Some(track)) {
                        workspace.editor.cancel_gestures();
                        ctx.request_repaint();
                    }
                    self.show_selection_detail(arrangement::SelectionDetail::Open, ctx);
                }
            }
            Action::SelectMixerMaster(generation) => {
                if let Some(workspace) = &mut self.workspace
                    && workspace.session.stamp().generation == generation
                {
                    workspace.arrangement.select_master();
                    if self.view == View::Session && self.studio.follow_track(None) {
                        workspace.editor.cancel_gestures();
                    }
                    self.show_selection_detail(arrangement::SelectionDetail::Follow, ctx);
                    ctx.request_repaint();
                }
            }
            Action::Rename | Action::RenameTrack(_) => {
                let target = match action {
                    Action::RenameTrack(track) => Some(track),
                    _ => None,
                };
                if let Some(workspace) = &self.workspace
                    && let Some(id) = target.or_else(|| {
                        workspace
                            .arrangement
                            .selection
                            .map(|selection| selection.track)
                    })
                    && let Some(value) = if id == TrackId::MASTER {
                        devices_editor::device_owner(&workspace.session, id).map(|(_, name)| name)
                    } else {
                        let track = workspace.song.track(id);
                        track
                            .filter(|_| workspace.session.track_index(id).is_some())
                            .map(|track| track.title.clone())
                    }
                {
                    if target.is_some() {
                        self.dispatch(Action::SelectTrack(id), ctx);
                    }
                    self.modal = Some(Modal::Rename {
                        track: id,
                        value,
                        initial_focus: true,
                    });
                }
            }
            Action::DeviceWindow => self.devices.open(),
            Action::AudioSettings => self
                .settings
                .open_page(settings::Page::Connection(settings::ConnectionPage::Audio)),
            Action::OutputBuffer(frames) => {
                if self.recording.busy() {
                    self.status("Finish recording before changing the audio output.");
                } else if let Some(workspace) = &self.workspace {
                    self.browser.stop_sample_player();
                    match self.playback.change_output_buffer(
                        ctx,
                        &workspace.session,
                        &workspace.song.tempo,
                        frames,
                    ) {
                        Ok(()) => {
                            self.devices.sync_buffer(&self.playback);
                            self.notice = None;
                        }
                        Err(error) => self.error("Could not change the audio buffer", error),
                    }
                }
            }
            Action::ResetDropouts => self.playback.reset_dropouts(),
            Action::Recovery => {
                if self.recovery_offer.is_some() {
                    self.modal = Some(Modal::Recovery);
                }
            }
            Action::History => {
                let Some(workspace) = &self.workspace else {
                    return;
                };
                let Some(path) = workspace.path() else { return };
                match ndms_history::read_history(path) {
                    Ok(index) => {
                        self.modal = Some(Modal::Versions(Box::new(
                            workspace_ui::history::HistoryBrowser::new(index)
                                .for_project(path.to_owned(), workspace.session.stamp()),
                        )));
                    }
                    Err(error) => self.error("Could not read version history", error),
                }
            }
            #[cfg(all(windows, target_pointer_width = "64"))]
            Action::ConnectAsio(selection) => {
                if self.recording.busy() {
                    self.status("Finish recording before changing the audio output.");
                } else if let Some(workspace) = &self.workspace {
                    self.browser.stop_sample_player();
                    let result = self
                        .playback
                        .connect_asio(ctx, &workspace.session, selection);
                    self.recording.sync_asio_input(self.playback.asio_input());
                    self.devices.sync_asio_rate(&self.playback);
                    match result {
                        Ok(()) => self.notice = None,
                        Err(error) => self.error("Could not connect audio output", error),
                    }
                }
            }
            #[cfg(all(windows, target_pointer_width = "64"))]
            Action::AsioControlPanel => {
                if self.recording.busy() {
                    self.status("Finish recording before opening the ASIO control panel.");
                } else if let Err(error) = self.playback.open_asio_panel() {
                    self.error("Could not open the ASIO control panel", error);
                }
            }
            // The device that plays a take uses new pairs at its next callback. Any other
            // device would need a new stream.
            Action::SetOutputPairs(device, pairs) => {
                if self.recording.capturing() && !self.playback.routes_live(&device) {
                    self.status("Finish recording before changing the audio output.");
                } else {
                    let asio = device.starts_with("asio:");
                    if !self.playback.set_output_pairs(device, pairs) {
                        self.status(if asio {
                            "Could not change ASIO output pairs. Check the connection and available channels."
                        } else {
                            "Output pairs saved. Apply output to use the new routing."
                        });
                    }
                }
            }
            Action::SetClickOutput(device, click) => {
                if self.recording.capturing() && !self.playback.routes_live(&device) {
                    self.status("Finish recording before changing the audio output.");
                } else {
                    self.playback.set_click_output(device, click);
                }
            }
            Action::Connect(route) => {
                if self.recording.busy() {
                    self.status("Finish recording before changing the audio output.");
                } else if let Some(workspace) = &self.workspace {
                    self.browser.stop_sample_player();
                    match self.playback.connect(ctx, &workspace.session, route) {
                        Ok(()) if self.playback.preparing => self.notice = None,
                        Ok(()) => self.status(
                            self.playback
                                .silent_output_message()
                                .unwrap_or("Audio output connected"),
                        ),
                        Err(error) => self.error("Could not connect audio output", error),
                    }
                }
            }
        }
    }

    fn poll_browser(
        &mut self,
        ctx: &Context,
    ) -> Option<(ndms_session::Stamp, Result<bool, String>)> {
        let preview_available = self.browser_visible
            && !self.clip_maximized
            && !self.recording.busy()
            && self.pending_project_save.is_none()
            && self.modal.is_none()
            && !self.exit_approved;
        if !preview_available {
            self.browser.stop_audition();
        }
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        // Settings and dialogs leave mapped tools alone. A take keeps its revision.
        if self.workspace.is_none()
            || self.show_welcome
            || self.exit_approved
            || self.strata_busy()
            || self.operation_modal_active()
            || self.recording.busy()
        {
            self.scripts.cancel_midi_tools();
        }
        // A collapsed Assistant skips its egui body when recording starts.
        self.assistant
            .sync_manual_search(self.recording.capturing());
        if self.pending_project_save.is_some() {
            return None;
        }
        if self.recording.capturing() {
            self.scripts
                .suspend_for_capture(self.script_recorder_interaction_available());
        } else if !self.scripts_visible || self.modal.is_some() || self.exit_approved {
            self.scripts.suspend_interaction();
        }
        if self.modal.is_some()
            || self.exit_approved
            || self.recording.capturing()
            || self.strata_busy()
        {
            return None;
        }
        let workspace = self.workspace.as_mut()?;
        let previous = workspace.session.stamp();
        let track = workspace.selected_track();
        let editor = &self.device_editor;
        self.browser
            .link_plugin_presets(|| editor.browser_plugin_catalog(previous.generation));
        let import = self
            .browser
            .pump(ctx, &mut workspace.session, track, self.playback.beat);
        if let Some(preset) = self.browser.take_preset_usage() {
            self.palette_usage
                .record(palette::UsageKey::User(preset), false);
        }
        if preview_available {
            self.browser.pump_previews(ctx, &mut self.playback);
        }
        Some((previous, import))
    }

    fn script_confirmation_allowed(&self) -> bool {
        !self.recording.busy() && self.script_confirmation_available()
    }

    fn script_confirmation_available(&self) -> bool {
        self.scripts_visible
            && !self.show_welcome
            && self.pending_project_save.is_none()
            && self.modal.is_none()
            && !self.operation_modal_active()
            && !self.exit_approved
    }

    fn script_recorder_interaction_available(&self) -> bool {
        self.script_confirmation_available() && self.script_playback_allowed(true)
    }

    fn script_playback_allowed(&self, stopping: bool) -> bool {
        !self.settings.is_open()
            && !self.parameter_recording_pending()
            && !self.tempo_recording.write_armed()
            && !self.strata_busy()
            && (stopping || (!self.playback.preparing && !self.playback.connecting_output()))
    }

    fn poll_panels(&mut self, ctx: &Context) {
        self.poll_panel_events(ctx);
        if let Some(workspace) = &mut self.workspace {
            self.listener_controls_visible = self
                .scripts
                .show_listener_controls(workspace, self.listener_controls_visible);
            let session = &workspace.session;
            let preview = self.scripts.listener_graph(session);
            // A running take keeps the tempo that it has learned from the callback.
            let dragged = (self.tempo_recording.heard())
                .filter(|_| !self.recording.busy())
                .map(|(bpm, written)| {
                    preview
                        .cloned()
                        .unwrap_or_default()
                        .with_tempo(bpm, written)
                });
            self.playback.sync_listener_graph(
                ctx,
                session,
                &workspace.song.tempo,
                dragged.as_ref().or(preview),
            );
        }
    }

    fn poll_panel_events(&mut self, ctx: &Context) {
        let browser = self.poll_browser(ctx);
        // Browser actions can withdraw a preset without changing the project stamp.
        self.sync_script_views();
        self.poll_script_voice(ctx);
        self.poll_script_recorder(ctx);
        if self.recording.capturing() {
            return;
        }
        // Dialogs leave the listeners alone, as in Nota. Saving and closing wait for the project.
        if browser.is_none()
            && (self.pending_project_save.is_some() || self.exit_approved || self.strata_busy())
        {
            return;
        }
        // An open dialog and a finished take act on the revision they started from.
        self.scripts.hold_listener_edits(
            self.recording.busy() || self.modal.as_ref().is_some_and(Modal::holds_revision),
        );
        let Some(workspace) = &mut self.workspace else {
            return;
        };
        self.scripts.selection_changed(ctx, workspace);
        self.scripts.session_runtime =
            self.playback
                .session_view(&workspace.session)
                .map(|mut view| {
                    self.recording
                        .share_slot_capture(&workspace.session, &mut view);
                    view
                });
        let playback = scripting::ListenerPlayback {
            scene: self.playback.listener_session_clock(),
            cv: self
                .playback
                .cv_readback(&workspace.session, &workspace.song.tempo),
        };
        let transport = ScriptTransport {
            playing: self.playback.playing,
            position_beats: self.playback.beat,
            loop_record_replace: self.recording.loop_record_replace(),
            session_selection: None,
        };
        let before_script = workspace.session.stamp();
        let clock = (self.playback.has_graph()).then(|| RoutingEdit::before(&workspace.session));
        let Some((previous, import)) = browser else {
            let change =
                self.scripts
                    .poll_listeners(&mut workspace.session, ctx, transport, Some(playback));
            if workspace.session.stamp() != before_script {
                let change = clock
                    .filter(|_| change == GraphChange::Edit)
                    .and_then(|clock| clock.tempo_change(&workspace.session))
                    .unwrap_or(change);
                self.revision_changed_for_graph(ctx, change);
            }
            return;
        };
        let change = self.scripts.poll_with_transport(
            &mut workspace.session,
            ctx,
            transport,
            Some(playback),
            self.mcp.server.as_ref(),
            &mut self.device_editor,
        );
        if workspace.session.stamp() != previous {
            let change = if previous != before_script {
                GraphChange::Edit
            } else {
                clock
                    .filter(|_| change == GraphChange::Edit)
                    .and_then(|clock| clock.tempo_change(&workspace.session))
                    .unwrap_or(change)
            };
            self.revision_changed_for_graph(ctx, change);
        }
        if let Some(landed) = self.browser.take_imported_clip()
            && let Some(workspace) = &mut self.workspace
        {
            match landed {
                browser::ImportedClip::Arrangement(track, index, clip)
                    if workspace
                        .session
                        .clip_id(track, ndms_session::ClipKind::Audio, index)
                        == Some(clip) =>
                {
                    workspace
                        .arrangement
                        .select_placed(std::iter::once((track, index, clip)), false);
                    workspace.arrangement.reveal_track(track);
                }
                browser::ImportedClip::Session(track, scene, clip)
                    if workspace.session.session_clip_id(track, scene) == Some(clip) =>
                {
                    workspace.arrangement.select_added_track(track);
                    self.studio.set_session_selection(
                        &workspace.session,
                        studio::SessionSelection::Slot { track, scene },
                    );
                }
                _ => {}
            }
        }
        if let Some(track) = self.browser.take_factory_kit_track()
            && let Some(workspace) = &mut self.workspace
            && workspace.session.track_index(track).is_some()
        {
            workspace.arrangement.select_added_track(track);
            self.show_devices_detail();
            self.finish_palette_kit(ctx, previous, track);
        }
        if let Err(error) = import {
            self.palette_kit = None;
            self.error("Could not import audio or apply a library action", error);
        }
        self.finish_palette_sound(ctx);
    }

    fn suspend_remote(&mut self) {
        let releases = self.remote.suspend();
        self.playback.clear_mix_previews();
        if let Some(workspace) = &self.workspace {
            for event in releases {
                self.playback
                    .remote_input(&workspace.session, &event, &mut self.recording);
            }
        }
    }

    fn reset_connections(&mut self) {
        self.stop_mcp();
        self.suspend_remote();
        self.remote.stop();
        self.remote.reset();
        self.remote_clock = None;
        self.assistant.reset();
        self.listener_restore = Some(Default::default());
    }

    fn tick_remote(&mut self, ctx: &Context, draining: bool) {
        let draining = draining || self.remote.poll_network();
        if !draining && !self.remote.running() {
            #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
            self.midi_monitor.set_phone_connected(false);
            return;
        }
        ctx.request_repaint_after(Duration::from_millis(33));
        self.remote.wake(ctx);
        self.remote.save_devices();
        let recording = self.recording.capturing();
        let record_on = recording || self.record_button_active();
        let live_take = self.recording.arrangement_captures_parameters()
            || self.recording.slot_indicator().is_some();
        // A take that hears no phone can still be ended by one.
        if !draining && recording && !live_take && !self.recording.can_stop() {
            self.suspend_remote();
            return;
        }
        // Nota keeps every phone playing under a dialog (RemoteHub.cs 125-200). Edits wait here,
        // since the dialog, the save or the take was prepared from the project as it is.
        let answering = !draining
            && (self.modal.is_some()
                || self.pending_project_save.is_some()
                || self.after_export.is_some());
        let refusal = if answering {
            Some(FINISH_DIALOG)
        } else if self.strata_busy() {
            Some(FINISH_STRATA)
        } else {
            self.workspace
                .as_ref()
                .is_some_and(|open| {
                    let volume = Command::SetMasterVolume { volume: 1.0 };
                    self.take_refuses(&Action::PanelCommands(open.session.stamp(), vec![volume]))
                })
                .then_some(FINISH_RECORDING)
        };
        let language = self.settings.current.ui_language();
        let busy = (answering || recording || self.strata_busy()).then(|| ndms_remote::Busy {
            refusal: refusal.map(|reason| language.text(reason)),
        });
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        let writing = self.parameter_write_available();
        let Some(workspace) = &mut self.workspace else {
            return;
        };
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        self.remote.prepare_phone(
            &mut self.midi_monitor,
            &workspace.session,
            writing,
            busy.is_none() && !draining,
        );
        let mut capabilities = self.playback.remote_capabilities(&workspace.session);
        capabilities.busy = busy;
        if recording {
            capabilities.notes = live_take;
            capabilities.expression = live_take;
            capabilities.cc = live_take;
        }
        capabilities.record_on = record_on;
        capabilities.recording = self.settings.current.remote_listener.phones_record;
        self.remote.set_host_capabilities(capabilities);
        let before = workspace.session.stamp();
        let selected = workspace.selected_track();
        let sample_rate = self
            .playback
            .input_clock()
            .map_or(song::EXPORT_RATE, |(rate, _)| rate);
        if self
            .remote_clock
            .as_ref()
            .is_none_or(|(stamp, rate, _)| *stamp != before || *rate != sample_rate)
        {
            self.remote_clock = ndms_transport::Transport::from_manifest(
                workspace.session.document().manifest(),
                sample_rate,
            )
            .ok()
            .map(|clock| (before, sample_rate, clock));
        }
        let Some((_, _, clock)) = &mut self.remote_clock else {
            self.suspend_remote();
            return;
        };
        if self.playback.playing {
            clock.play(recording);
        } else {
            clock.stop();
        }
        let _ = clock.seek(self.playback.beat);
        let has_clients = !draining && self.remote.has_active_clients();
        if has_clients {
            let selection = (self.view == View::Session)
                .then(|| self.studio.session_selection(&workspace.session))
                .flatten();
            #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
            let controller_focus =
                self.midi_monitor
                    .remote_focus(&workspace.session, selected, &self.device_editor);
            #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
            let controller_focus = None;
            self.remote.present(
                workspace,
                &self.playback,
                &self.settings,
                ctx,
                controller_focus,
                connections::RemoteSessionPresentation {
                    selection,
                    orientation: self.settings.current.session_grid,
                    take: self.recording.remote_slot_take(before.generation),
                    plugin: self.device_editor.remote_plugin(&workspace.session),
                    pages: self.midi_monitor.edited_pages(),
                },
            );
            let watched = self.remote.watched_plugin_parameters(&workspace.session);
            self.device_editor
                .watch_remote_plugin(&workspace.session, &watched);
        }
        let notes = if !recording
            && has_clients
            && !self.exit_approved
            && (self.editor_visible || workspace.editor.is_floating())
        {
            workspace.editor.remote_articulation_selection(
                &workspace.session,
                &workspace.song,
                workspace.arrangement.selection,
            )
        } else {
            None
        };
        let events = self
            .remote
            .tick(&mut workspace.session, clock, selected, notes);
        if workspace.session.stamp() != before {
            self.revision_changed(ctx);
        }
        if draining {
            self.playback.clear_mix_previews();
        }
        for event in events
            .into_iter()
            .filter(|event| event.generation == before.generation)
        {
            use ndms_remote::HostAction;
            if matches!(
                event.action,
                HostAction::NoteOn { .. }
                    | HostAction::NoteOff { .. }
                    | HostAction::Expression { .. }
                    | HostAction::ControlChange { .. }
            ) {
                if let Some(workspace) = &self.workspace {
                    self.playback
                        .remote_input(&workspace.session, &event, &mut self.recording);
                }
            } else if answering
                && !matches!(
                    event.action,
                    HostAction::Stop | HostAction::Record { on: false }
                )
            {
                if !matches!(event.action, HostAction::MasterVolume { .. }) {
                    let reason = language.text(FINISH_DIALOG);
                    self.remote.toast(event.connection, reason);
                }
            } else if !draining {
                #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
                if let HostAction::PhoneControls { moves, learning } = event.action {
                    // A preceding transport command in this batch may have closed the pass.
                    if writing == self.parameter_write_available()
                        && let Some(workspace) = &self.workspace
                    {
                        if !writing && !learning {
                            self.device_editor
                                .turn_remote_plugin(ctx, &workspace.session, &moves);
                        }
                        let commands = self.midi_monitor.phone_commands(
                            &workspace.session,
                            moves,
                            learning,
                            event.host_time,
                            writing,
                        );
                        let learned = match commands.as_slice() {
                            [
                                Command::SetSongMidiMapping {
                                    mapping: Some(mapping),
                                    name,
                                    ..
                                },
                            ] => Some((mapping.source, name.clone())),
                            _ => None,
                        };
                        let before = workspace.session.stamp();
                        if !commands.is_empty() {
                            let action = Action::ControllerCommands(commands);
                            self.dispatch_from_phone(event.connection, action, ctx);
                        }
                        if let Some((ndms_session::LaunchSource::Phone { number, .. }, name)) =
                            learned
                            && self
                                .workspace
                                .as_ref()
                                .is_some_and(|workspace| workspace.session.stamp() != before)
                        {
                            self.remote.learned(event.connection, number, &name);
                        }
                    }
                    continue;
                }
                if let HostAction::Record { on } = event.action {
                    if let Some(problem) = self.record_from_phone(on, ctx) {
                        self.remote.toast(event.connection, &problem);
                    }
                    continue;
                }
                self.remote_event(ctx, event.connection, event.action);
            }
        }
    }

    /// The project values of XY and Macros moves whose fingers are still down on a phone.
    pub(crate) fn held_phone_commands(&mut self) -> Vec<Command> {
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        if self.remote.running()
            && let Some(workspace) = &self.workspace
        {
            let moves = self.remote.held_moves(workspace.session.stamp());
            return self
                .midi_monitor
                .phone_commands(&workspace.session, moves, false, None, false);
        }
        vec![]
    }

    fn remote_select_track(&mut self, ctx: &Context, track: ndms_session::TrackId) {
        let Some(workspace) = &self.workspace else {
            return;
        };
        if workspace.session.track_index(track).is_none() {
            return;
        }
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        {
            self.midi_monitor.follow_remote_track(workspace, track);
            if workspace.selected_track() != Some(track) {
                let device = self
                    .device_editor
                    .hardware_focus_name(&workspace.session, track)
                    .map(|(id, _)| id);
                self.midi_monitor
                    .set_remote_page(&self.remote, track, device, 0);
            }
        }
        let scene = (self.view == View::Session).then(|| {
            match self.studio.session_selection(&workspace.session) {
                Some(
                    studio::SessionSelection::Slot { scene, .. }
                    | studio::SessionSelection::Scene(scene),
                ) => scene,
                None => 0,
            }
        });
        self.dispatch(Action::SelectTrack(track), ctx);
        if let Some(workspace) = &mut self.workspace {
            workspace.arrangement.reveal_track(track);
            if let Some(scene) = scene {
                self.studio.set_session_selection(
                    &workspace.session,
                    studio::SessionSelection::Slot { track, scene },
                );
            }
        }
        ctx.request_repaint();
    }

    fn remote_event(&mut self, ctx: &Context, connection: u64, action: ndms_remote::HostAction) {
        use ndms_remote::HostAction;
        use studio::StudioPlayback;
        let action = match action {
            HostAction::Play if self.playback.playing => return,
            HostAction::Play => Action::PlayStop,
            HostAction::Stop => Action::Stop,
            HostAction::Seek { beat } => Action::Seek(beat),
            HostAction::Undo => Action::Undo,
            HostAction::Edit { commands } => {
                let Some(open) = &self.workspace else {
                    return;
                };
                // A pass of the automation writer takes these as it takes a controller's.
                let recorded = self.parameter_write_available()
                    && (commands.iter())
                        .all(|command| open.session.recordable_parameter(command).is_some());
                if recorded {
                    Action::ControllerCommands(commands)
                } else {
                    Action::PanelCommands(open.session.stamp(), commands)
                }
            }
            HostAction::Scene { scene } => Action::Studio(StudioPlayback::LaunchScene(scene)),
            HostAction::Launch { track, scene } => {
                Action::Studio(StudioPlayback::LaunchSlot { track, scene })
            }
            HostAction::StopSlot { track } => Action::Studio(StudioPlayback::StopSlot(track)),
            HostAction::Cancel { track, scene } => {
                Action::Studio(StudioPlayback::CancelSlot { track, scene })
            }
            HostAction::CancelScene { scene } => Action::Studio(StudioPlayback::CancelScene(scene)),
            HostAction::StopAll => Action::Studio(StudioPlayback::StopAll),
            other => return self.remote_view_event(ctx, other),
        };
        self.dispatch_from_phone(connection, action, ctx);
    }

    /// What a phone changes without asking the project or the transport.
    fn remote_view_event(&mut self, ctx: &Context, action: ndms_remote::HostAction) {
        use ndms_remote::HostAction;
        match action {
            HostAction::SelectTrack { track } => self.remote_select_track(ctx, track),
            #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
            HostAction::FocusDevice { track, device } => {
                if let Some(workspace) = &self.workspace
                    && self
                        .device_editor
                        .select_remote_device(&workspace.session, track, device)
                {
                    if workspace.selected_track() != Some(track) {
                        self.remote_select_track(ctx, track);
                    }
                    self.midi_monitor
                        .set_remote_page(&self.remote, track, Some(device), 0);
                    ctx.request_repaint();
                }
            }
            #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
            HostAction::SetDevicePage {
                track,
                device,
                page,
            } => {
                if let Some(workspace) = &self.workspace
                    && workspace.selected_track() == Some(track)
                    && self
                        .device_editor
                        .hardware_focus_name(&workspace.session, track)
                        .is_some_and(|(id, _)| id == device)
                {
                    self.midi_monitor
                        .set_remote_page(&self.remote, track, Some(device), page);
                    ctx.request_repaint();
                }
            }
            HostAction::Undone => {
                // As the desktop's own Undo does.
                self.assistant.cancel_turn();
                self.status(
                    self.settings
                        .preview()
                        .ui_language()
                        .text("Undone from a phone")
                        .to_owned(),
                );
            }
            HostAction::Tempo { .. }
            | HostAction::Loop { .. }
            | HostAction::Metronome { .. }
            | HostAction::MasterVolume { .. } => {}
            _ => self.error(
                "Remote request unavailable",
                "The current desktop audio path does not support this action.",
            ),
        }
    }

    fn tick(&mut self, ctx: &Context) -> bool {
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        self.sync_mapped_session_sources();
        if self.modal.is_some()
            || self.recording.busy()
            || self.export.is_some()
            || self.freeze.is_some()
            || self.after_export.is_some()
        {
            self.playback.withdraw_device_action();
        }
        if self.device_editing_blocked()
            || self.pending_project_save.is_some()
            || self.recording.busy()
            || self.strata_busy()
        {
            self.playback.interrupt_custom_replacement(
                self.workspace.as_ref().map(|workspace| &workspace.session),
            );
        }
        let was_playing = self.playback.playing;
        let recording = playback::RecordingActivity {
            transport: self.recording.holds_transport(),
            strata: self.strata_busy(),
        };
        if let Some(workspace) = &mut self.workspace {
            if workspace.assets.poll() {
                workspace.refresh();
            }
            let previous = workspace.session.stamp();
            let end_beat = workspace.end_beat();
            self.playback.tick(
                ctx,
                &mut workspace.session,
                &workspace.song.tempo,
                end_beat,
                recording,
                |launch| self.scripts.launched(ctx, launch),
            );
            let mut replacement = self.playback.take_custom_replacement_notice();
            if let Some(Ok(custom_devices::Notice::ReplacementApplied {
                review, library, ..
            })) = &mut replacement
                && self.browser.saved_devices.available()
                && let Ok(card) = self.browser.saved_devices.card(review)
            {
                *library = card;
            }
            let current = workspace.session.stamp();
            if previous != current {
                if matches!(
                    replacement,
                    Some(Ok(custom_devices::Notice::ReplacementApplied { stamp, .. })) if stamp == current
                ) {
                    self.revision_changed_for_graph(ctx, GraphChange::CustomReplacement);
                } else {
                    self.revision_changed(ctx);
                }
            } else {
                self.browser
                    .poll_import_graph(ctx, &workspace.session, &self.playback);
            }
            if let Some(result) = replacement {
                self.device_editor.finish_custom_replacement(result);
            }
        }
        let damaged = self
            .workspace
            .as_mut()
            .and_then(|workspace| workspace.assets.damaged.take_message());
        if let Some(message) = damaged
            .or_else(|| self.playback.damaged.take_message())
            .or_else(|| self.playback.take_skipped_notice())
            && !self.notice.as_ref().is_some_and(|notice| notice.error)
        {
            self.status(message);
        }
        self.keep_scene_clock(ctx);
        self.keep_mod_wheels(ctx);
        self.keep_played_parameters(ctx);
        if was_playing && !self.playback.playing {
            self.finish_transport_automation(ctx);
        }
        if let Some((message, error)) = self.playback.take_output_notice() {
            self.notice = Some(match self.notice.take() {
                // At startup this follows a notice about plug-ins or recovery. Keep both.
                Some(earlier) if error => Notice {
                    message: format!("{} {message}", earlier.message),
                    error,
                    dropout: false,
                },
                Some(earlier) if earlier.error => earlier,
                _ => Notice {
                    message,
                    error,
                    dropout: false,
                },
            });
        }
        self.recording.sync_asio_input(self.playback.asio_input());
        // Drain timestamped input before closing the take at its stop frame.
        let recording_after_typing = self.recording.gamepad_take().is_some()
            || (self.recording.capturing() && self.remote.running());
        if !recording_after_typing {
            self.recording_tick(ctx);
        }
        self.drain_session_events();
        self.tick_mcp_scene_capture(ctx);
        scripting::SceneCapture::poll(
            &mut self.script_scene_capture,
            &mut self.playback,
            self.workspace
                .as_ref()
                .filter(|_| !self.recording.busy())
                .map(|workspace| &workspace.session),
            ctx,
        );
        self.tick_export(ctx);
        self.tick_freeze(ctx);
        if self.exit_approved {
            return recording_after_typing;
        }
        if !self.strata_busy() {
            self.tick_clip_analysis(ctx);
            self.tick_consolidation(ctx);
            self.tick_midi_drop(ctx);
        }
        // Record queued controller moves before a remote Stop or Seek closes the pass.
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        if (self.tempo_recording.write_armed() && self.playback.playing
            || self.recording.arrangement_captures_parameters())
            && (self.mcp.server.is_some() || self.remote.running())
        {
            self.poll_midi_controller(ctx);
        }
        self.restore_listeners(ctx);
        self.tick_mcp(ctx);
        self.tick_remote(ctx, false);
        self.tick_strata(ctx);
        self.tick_auto_shift(ctx);
        self.tick_card_job(ctx);
        if let Some(workspace) = &self.workspace
            && (workspace.session.is_dirty() || self.scripts.unsaved_drafts())
            && self.recovery_offer.is_none()
            && let Some(recovery) = &mut self.recovery
        {
            let now = Instant::now();
            let next = self.autosave_at.get_or_insert(now + RECOVERY_INTERVAL);
            if now >= *next {
                let document = self.scripts.document_with_drafts(&workspace.session);
                let result = recovery.autosave(&document, workspace.path());
                *next = now + RECOVERY_INTERVAL;
                self.autosave_result(result, "Could not update crash recovery");
                ctx.request_repaint_after(RECOVERY_INTERVAL);
            } else {
                ctx.request_repaint_after(next.saturating_duration_since(now));
            }
        }
        recording_after_typing
    }

    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    fn script_controller_idle(&self) -> bool {
        self.controller_launch_available()
            && !self.recording.busy()
            && !self.parameter_recording_pending()
    }

    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    fn poll_midi_controller(&mut self, ctx: &Context) {
        if !self.mcp.host.controllers.simulation_requested() {
            self.midi_monitor.clear_simulator();
        }
        let mut budget = midi_monitor::Monitor::PACKET_LIMIT;
        loop {
            self.prepare_script_midi_learn(ctx);
            self.publish_parameter_latches(ctx);
            self.follow_hosted_recording();
            self.sync_hardware_surface_tracks();
            let workspace = self.workspace.as_ref();
            let stamp = workspace.map(|ws| ws.session.stamp());
            let selected = workspace.and_then(Workspace::selected_track);
            let recording_slots = self.controller_recording_slots();
            let allowed = self.controller_launch_available();
            let editing = allowed && !self.recording.busy();
            self.midi_monitor
                .set_tools_enabled(self.midi_tool_available());
            if !self.script_controller_idle() {
                self.midi_monitor.sync_script_learn(None);
            }
            let writing_parameters =
                allowed && self.recording.arrangement_parameter_position().is_some();
            let (controls, launches, tools) = self.midi_monitor.poll_hosted(
                ctx,
                (workspace.map(|ws| &ws.session), selected),
                (
                    editing,
                    writing_parameters,
                    recording_slots.as_slice(),
                    &mut budget,
                ),
                allowed,
                &mut self.device_editor,
                |note, channel, number, value| {
                    self.scripts
                        .midi_event(ctx, selected, note, channel, number, value)
                },
            );
            self.record_hosted_moves(ctx);
            if self.midi_monitor.take_reveal_mappings() {
                self.browser.reveal_manual_tab("ui:browser.tab.midi-map");
                self.browser_visible = true;
                self.clip_maximized = false;
                ctx.request_repaint();
            }
            let profile_action = self.midi_monitor.take_profile_action();
            for launch in launches {
                self.controller_launch(ctx, launch);
            }
            let current_stamp = self.workspace.as_ref().map(|ws| ws.session.stamp());
            if !controls.is_empty()
                && stamp == current_stamp
                && self.controller_launch_available()
                && (editing && !self.recording.busy()
                    || writing_parameters
                        && self.recording.arrangement_parameter_position().is_some())
            {
                self.dispatch_hardware_controller_commands(controls, ctx);
            }
            if let Some((action, timestamp, companion)) = profile_action
                && stamp.map(|stamp| stamp.generation)
                    == current_stamp.map(|stamp| stamp.generation)
            {
                self.dispatch_ordered_profile_action(ctx, action, timestamp, companion);
            }
            if !writing_parameters && let Some(workspace) = &self.workspace {
                self.scripts
                    .queue_midi_tools(&workspace.session, ctx, tools);
            }
            self.release_inactive_hardware_faders(ctx);
            if budget == 0 || (profile_action.is_none() && !self.midi_monitor.pending_other_port())
            {
                break;
            }
        }
        self.update_hardware_surface(ctx);
    }

    fn finish_frame_input(&mut self, ctx: &Context, recording_after_typing: bool) {
        self.typing_input(ctx);
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        {
            self.midi_monitor.finish_profile_ui(ctx);
            self.performance_midi_input(ctx);
            self.poll_midi_controller(ctx);
        }
        if recording_after_typing {
            self.recording_tick(ctx);
        }
    }

    fn defer_quit(
        &mut self,
        ctx: &Context,
        close_requested: bool,
        menu_requested: bool,
        actions: &mut Vec<Action>,
    ) {
        if self.exit_approved {
            return;
        }
        if close_requested {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
        }
        if close_requested || menu_requested {
            // Read-only help must not swallow the system's quit request.
            if let Some(Modal::Help(dialog)) = &self.modal {
                dialog.acknowledge(&mut self.settings.current.last_seen_version);
                self.modal = None;
            }
            if self.modal.is_none() {
                if let Some(id) = focused_text(ctx) {
                    ctx.memory_mut(|memory| memory.surrender_focus(id));
                }
                actions.push(Action::Transition(Transition::Quit));
            } else if menu_requested {
                ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, ViewportCommand::Focus);
            }
        }
    }

    fn can_toggle_fullscreen(&self, ctx: &Context) -> bool {
        ctx.viewport_id() == egui::ViewportId::ROOT
            && self.modal.is_none()
            && !self.settings.is_open()
            && !self.ime_active
            && !self.ime_input
            && ctx.memory(|memory| memory.top_modal_layer().is_none())
            && ctx.input(|input| input.focused && input.viewport().minimized != Some(true))
    }

    fn toggle_fullscreen(&mut self, ctx: &Context) {
        if !self.can_toggle_fullscreen(ctx) {
            return;
        }
        let (fullscreen, maximized) = ctx.input(|input| {
            let viewport = input.viewport();
            (viewport.fullscreen == Some(true), viewport.maximized)
        });
        ctx.send_viewport_cmd(ViewportCommand::Fullscreen(!fullscreen));
        if fullscreen {
            if let Some(maximized) = self.maximized_before_fullscreen.take() {
                ctx.send_viewport_cmd(ViewportCommand::Maximized(maximized));
            }
        } else if !cfg!(target_os = "macos") {
            // AppKit restores zoom itself, and egui does not report live zoom on macOS.
            self.maximized_before_fullscreen = maximized;
        }
    }

    fn edit_arrangement_tracks(
        &mut self,
        ctx: &Context,
        stamp: ndms_session::Stamp,
        edit: arrangement::TrackEdit,
        tracks: &[TrackId],
    ) {
        use arrangement::TrackEdit::*;
        let language = self.settings.current.ui_language();
        let Some(workspace) = &mut self.workspace else {
            return;
        };
        if workspace.session.stamp() != stamp {
            self.status(language.text("The track selection changed."));
            return;
        }
        if !matches!(edit, Paste) && tracks.is_empty() {
            self.status(language.text("Select a track in the arrangement."));
            return;
        }
        let clipboard = if matches!(edit, Copy | Cut) {
            let snapshot = match workspace.session.copy_tracks(tracks) {
                Ok(snapshot) => snapshot,
                Err(error) => {
                    self.error(language.text("Could not copy tracks"), error);
                    return;
                }
            };
            if matches!(edit, Copy) {
                workspace.arrangement.copy_track_snapshot(snapshot);
                self.status(language.text("Tracks copied"));
                return;
            }
            Some(snapshot)
        } else {
            None
        };
        let pasted = if matches!(edit, Paste) {
            let Some(snapshot) = workspace.arrangement.track_clipboard() else {
                self.status(language.text("Copy tracks before pasting."));
                return;
            };
            Some(snapshot.clone())
        } else {
            None
        };
        let mut selected = None;
        let mut committed = false;
        self.edit(ctx, |session| {
            let next = match edit {
                Cut | Delete => session.delete_tracks(stamp, tracks)?,
                Paste | Duplicate => {
                    let (next, ids) = match pasted.as_ref() {
                        Some(snapshot) => {
                            session.paste_tracks(stamp, snapshot, tracks.last().copied())?
                        }
                        None => session.duplicate_tracks(stamp, tracks)?,
                    };
                    selected = Some(ids);
                    next
                }
                Copy => unreachable!(),
            };
            committed = true;
            Ok(next)
        });
        if committed && let Some(workspace) = &mut self.workspace {
            if let Some(clipboard) = clipboard {
                workspace.arrangement.copy_track_snapshot(clipboard);
            }
            if let Some(selected) = selected {
                workspace.arrangement.select_pasted_tracks(selected);
            }
            workspace.arrangement.focus_track_headers(ctx);
        }
    }

    fn tool_keyboard_shortcuts(&self, ctx: &Context, actions: &mut Vec<Action>) {
        if !self.palette_available()
            || midi_monitor::ports::editing(ctx)
            || self.palette.is_some()
            || self.ime_active
            || self.ime_input
            || focused_text(ctx).is_some()
            || egui::Popup::is_any_open(ctx)
            || !self.settings.current.has_tool_shortcuts()
            || !ctx.input(|input| {
                input.events.iter().any(|event| {
                    matches!(
                        event,
                        Event::Key {
                            pressed: true,
                            repeat: false,
                            ..
                        }
                    )
                })
            })
            || ctx.memory(|memory| memory.top_modal_layer().is_some())
        {
            return;
        }
        let Some(workspace) = &self.workspace else {
            return;
        };
        let mut tools = self.scripts.keyboard_tools(&workspace.session);
        if let Some(index) =
            ctx.input_mut(|input| self.settings.current.consume_tool_shortcut(input, &tools))
        {
            actions.push(Action::RunPaletteTool(
                tools.swap_remove(index).run(Default::default()),
            ));
        }
    }

    fn command_shortcuts(
        &mut self,
        ctx: &Context,
        actions: &mut Vec<Action>,
        cancel: &mut Option<bool>,
    ) {
        if self.bounce_key_down {
            ctx.input_mut(|input| {
                self.bounce_key_down = input.focused && !input.key_released(egui::Key::V);
                input.events.retain(|event| {
                    !matches!(
                        event,
                        Event::Key {
                            key: egui::Key::V,
                            pressed: false,
                            ..
                        }
                    )
                });
            });
        }
        if self.modal.is_some()
            || midi_monitor::ports::editing(ctx)
            || self.operation_modal_active()
            || self.pending_project_save.is_some()
            || self.ime_active
            || self.ime_input
        {
            return;
        }
        if self.palette_host_available(ctx.viewport_id())
            && !egui::Popup::is_any_open(ctx)
            && palette::shortcut(
                ctx,
                self.settings
                    .current
                    .bindings(settings::Shortcut::CommandPalette),
            )
        {
            actions.push(Action::TogglePalette);
            return;
        }
        if self.settings.is_open() {
            let tools = self
                .workspace
                .as_ref()
                .filter(|_| self.settings.showing_shortcuts())
                .map_or_else(Vec::new, |workspace| {
                    self.scripts.keyboard_tools(&workspace.session)
                });
            self.settings.capture(ctx, &tools);
            return;
        }
        if self.palette.is_some() {
            return;
        }
        if !ctx.input(|input| {
            input.focused
                && input.viewport().minimized != Some(true)
                && !input.events.contains(&Event::WindowFocused(false))
        }) {
            return;
        }
        self.app_menu_shortcut(ctx);
        use settings::Shortcut::*;
        let text_active = focused_text(ctx);
        let shortcuts = &self.settings.current;
        let can_toggle_fullscreen = self.can_toggle_fullscreen(ctx);
        let can_toggle_clip = self.can_toggle_clip_maximized(ctx);
        let browser_visible = self.browser_visible && !self.clip_maximized;
        let project_control_focused = workspace_ui::project_control_focused(ctx)
            || (browser_visible && self.browser.tool_has_focus(ctx));
        let activation_focused = ctx
            .memory(|memory| memory.focused())
            .and_then(|id| ctx.read_response(id))
            .is_some_and(|response| response.enabled() && response.sense.senses_click());
        let popup_open = egui::Popup::is_any_open(ctx);
        let detail_focus = self.detail_has_focus(ctx);
        if !self.studio.editing_selection()
            && !popup_open
            && !self.show_welcome
            && text_active.is_none()
            && ctx.memory(|m| m.top_modal_layer().is_none())
        {
            if self.view == View::Modular
                && !detail_focus
                && !self.device_editing_blocked()
                && !self.browser.files_have_focus(ctx)
                && let Some(ws) = &self.workspace
                && let Some(commands) =
                    self.studio
                        .modular_shortcut(ctx, shortcuts, &ws.session, ws.modular_track())
            {
                if !commands.is_empty() {
                    actions.push(Action::PanelCommands(ws.session.stamp(), commands));
                }
                return;
            }
            if detail_focus
                && !self.device_editing_blocked()
                && let Some(ws) = &self.workspace
            {
                let grid = !self.devices_detail_visible
                    && ws.editor.grid_scale.is_some()
                    && ws
                        .editor
                        .roll_grid_id
                        .is_some_and(|id| ctx.memory(|m| m.has_focus(id)));
                if ctx.input_mut(|input| {
                    if grid
                        && shortcuts
                            .bindings(ClipToolHoldSecondary)
                            .iter()
                            .flatten()
                            .any(|key| {
                                input.key_pressed(key.logical_key)
                                    && input.modifiers.matches_exact(key.modifiers)
                            })
                    {
                        return false;
                    }
                    shortcuts.consume(input, CycleDetailTab)
                }) {
                    ctx.memory_mut(|m| m.move_focus(egui::FocusDirection::None));
                    ctx.data_mut(|data| data.insert_temp(egui::Id::new("cycle-detail-tab"), true));
                    return;
                }
            }
            if self.assistant.manual_anchor().is_none()
                && (detail_focus || self.arrangement_visible() || self.view == View::Session)
            {
                self.retain_clip_focus_on_escape(ctx);
                *cancel = shortcuts.take_cancel(ctx);
            }
            if self.view == View::Session
                && !self.clip_maximized
                && !detail_focus
                && !self.browser.files_have_focus(ctx)
                && let Some(ws) = &self.workspace
                && self.studio.session_selection(&ws.session).is_some()
                && self.studio.session_keys_available(ctx, &ws.session)
            {
                if ctx.input_mut(|input| shortcuts.consume(input, RenameSession)) {
                    if !self.recording.busy() {
                        self.studio.rename_selection(&ws.session);
                    }
                    return;
                }
                if !(activation_focused && ctx.input(|i| i.key_pressed(egui::Key::Enter)))
                    && let Some(key) = ctx
                        .input_mut(|input| shortcuts.consume_binding(input, LaunchSelection, false))
                {
                    if let Some(action) =
                        self.studio
                            .launch_selection(&ws.session, key, &self.recording)
                    {
                        actions.push(action);
                    }
                    return;
                }
            }
        }
        let track_menu = arrangement::add_track::TrackMenu::active_context(ctx);
        let mut rename_popup = None;
        let transport_overflow_open = workspace_ui::transport_overflow::is_open(ctx);
        let can_dismiss_welcome = self.show_welcome && !popup_open;
        if !self.show_welcome && browser_visible && self.workspace.is_some() && !popup_open {
            self.browser.handle_shortcuts(ctx, shortcuts);
        }
        let browser_focused = browser_visible && self.browser.files_have_focus(ctx);
        let arrangement_visible = self.arrangement_visible();
        let device_focus = palette::device_chain_has_focus(ctx, None);
        if !self.show_welcome && !popup_open && text_active.is_none() && device_focus {
            self.device_editor.capture_group_shortcut(ctx, shortcuts);
        }
        let track_headers_focused = self.view == View::Arrangement
            && self
                .workspace
                .as_ref()
                .is_some_and(|workspace| workspace.arrangement.headers_focused(ctx));
        if !self.show_welcome && !popup_open && text_active.is_none() {
            self.device_editor.capture_patch_shortcuts(ctx);
        }
        let clip_focused = arrangement_visible
            && !popup_open
            && text_active.is_none()
            && !self.exit_approved
            && self
                .workspace
                .as_ref()
                .is_some_and(|ws| ws.arrangement.clip_edit_focused(ctx));
        if clip_focused
            && self.assistant.manual_anchor().is_none()
            && !popup_open
            && text_active.is_none()
            && !self.studio.editing_selection()
            && !ctx.input(|i| i.pointer.any_down())
            && cancel.unwrap_or_else(|| ctx.input(|i| i.key_pressed(egui::Key::Escape)))
            && let Some(ws) = &mut self.workspace
            && let Some(track) = ws.selected_track()
        {
            ws.arrangement.select(track);
        }
        let clip_key = if clip_focused {
            shortcuts.focused_clip_key(
                ctx,
                self.workspace
                    .as_ref()
                    .is_some_and(|ws| ws.arrangement.has_clip_or_range_selection()),
            )
        } else if self.view == View::Session
            && !self.show_welcome
            && !popup_open
            && text_active.is_none()
            && let Some(workspace) = &self.workspace
        {
            let keys = self.studio.edit_keys(ctx, &workspace.session);
            if let Some(id) = ctx.input_mut(|input| shortcuts.cell_key(input, keys)) {
                actions.push(Action::SessionEdit(workspace.session.stamp(), id));
            }
            None
        } else {
            None
        };
        if let Some(id) = clip_key
            && let Ok(action) = self.command_action(id, ctx, ctx.viewport_id())
        {
            actions.push(action);
        }
        if self.scripts_visible && !self.show_welcome && !popup_open {
            if text_active.is_none() {
                self.scripts.patch_graph_history_shortcuts(ctx);
            } else if let Some(workspace) = &self.workspace
                && let Some(action) = self.scripts.source_shortcut(ctx, &workspace.session)
            {
                actions.push(Action::Script(action));
            }
        }
        // Only global commands surrender editor focus.
        let prior_actions = actions.len();
        ctx.input_mut(|input| {
            for (id, action) in [
                (New, Action::Transition(Transition::New)),
                (Open, Action::OpenPicker),
                (Save, Action::Save),
                (SaveVersionWithNote, Action::SaveVersionWithNote),
                (SaveAs, Action::SaveAs { version: false }),
                (Export, Action::Export),
                (Quit, Action::Transition(Transition::Quit)),
            ] {
                if (!self.show_welcome || matches!(id, New | Open | Quit))
                    && shortcuts.consume_file_command(input, id, text_active.is_some())
                {
                    actions.push(action);
                }
            }
            if can_dismiss_welcome && input.consume_key(egui::Modifiers::NONE, egui::Key::Escape) {
                actions.push(Action::DismissWelcome);
            }
            if input.focused
                && !popup_open
                && !self.exit_approved
                && shortcuts.consume_file_command(input, ToggleAssistant, text_active.is_some())
            {
                actions.push(Action::ToggleAssistant);
            }
            if text_active.is_some() {
                return;
            }
            if can_toggle_fullscreen && shortcuts.consume(input, Fullscreen) {
                actions.push(Action::ToggleFullscreen);
            }
            if self.show_welcome {
                // The start screen's own menus show these keys.
                for id in [SettingsOpen, Downloads, Documentation, WhatsNew, About] {
                    if !popup_open && shortcuts.consume(input, id) {
                        actions.push(Action::WindowCommand(id));
                    }
                }
                return;
            }
            if can_toggle_clip && !popup_open && shortcuts.consume(input, MaximizeClip) {
                actions.push(Action::ToggleClipMaximized);
            }
            for (id, action) in WINDOW_SHORTCUTS {
                if shortcuts.consume(input, id) {
                    actions.push(action);
                }
            }
            if shortcuts.consume(input, Rename) {
                if let Some(menu) = track_menu {
                    if let Some(track) = menu.rename_target {
                        actions.push(Action::RenameTrack(track));
                        rename_popup = Some(menu.popup);
                    }
                } else {
                    actions.push(Action::Rename);
                }
            }
            if let Some(workspace) = &mut self.workspace {
                if self.view == View::Session
                    && !popup_open
                    && input.focused
                    && !input.events.contains(&Event::WindowFocused(false))
                {
                    for (step, shortcut, ..) in palette::SessionStep::ALL {
                        if shortcuts.consume(input, shortcut) {
                            actions.push(Action::MoveSession(step));
                        }
                    }
                }
                if arrangement_visible
                    && !popup_open
                    && input.focused
                    && !input.events.contains(&Event::WindowFocused(false))
                    && shortcuts.consume(input, ShowPlayhead)
                {
                    actions.push(Action::ShowPlayhead);
                }
                if !popup_open
                    && input.focused
                    && !input.events.contains(&Event::WindowFocused(false))
                    && shortcuts.consume(input, AutomationMode)
                {
                    actions.push(Action::ToggleAutomationMode);
                }
                if !popup_open && shortcuts.consume(input, Loop) {
                    actions.push(Action::PanelCommands(
                        workspace.session.stamp(),
                        vec![
                            workspace
                                .arrangement
                                .keyboard_loop(&workspace.session, &workspace.song),
                        ],
                    ));
                }
                if input.focused
                    && !popup_open
                    && !self.exit_approved
                    && shortcuts.consume(input, RetryTake)
                    && self.recording.can_retry_take()
                {
                    actions.push(Action::Recording(record::RecordingAction::RetryTake));
                }
                if input.focused && !popup_open && shortcuts.consume(input, LoopRecordMode) {
                    actions.push(Action::Recording(record::RecordingAction::SetLoopMode {
                        replace: !self.recording.loop_record_replace(),
                    }));
                }
                if arrangement_visible
                    && !popup_open
                    && input.focused
                    && shortcuts.consume_bounce(input, &mut self.bounce_key_down)
                {
                    actions.push(Action::PasteBounced(workspace.session.stamp(), None));
                }
                if self.view == View::Arrangement
                    && !self.clip_maximized
                    && shortcuts.consume(input, Consolidate)
                {
                    actions.push(Action::ConsolidateClips);
                }
                if self.view == View::Arrangement
                    && !self.clip_maximized
                    && !popup_open
                    && !browser_focused
                    && input.focused
                {
                    let track_keys = [
                        EditSelectAll,
                        EditCopy,
                        EditCut,
                        EditPaste,
                        EditDuplicate,
                        EditDelete,
                    ];
                    if track_headers_focused
                        && let Some(key) = shortcuts.cell_key(input, &track_keys)
                    {
                        if key == EditSelectAll {
                            workspace
                                .arrangement
                                .select_all_headers(&workspace.session, &workspace.song);
                        }
                        if let Some(edit) = arrangement::TrackEdit::of(key) {
                            let tracks = workspace.arrangement.track_edit_targets(
                                &workspace.session,
                                &workspace.song,
                                edit,
                            );
                            actions.push(Action::TrackEdit(
                                workspace.session.stamp(),
                                edit,
                                tracks,
                            ));
                        }
                    }
                    let ungroup = !device_focus && shortcuts.consume(input, UngroupTracks);
                    if !device_focus && (ungroup || shortcuts.consume(input, GroupTracks)) {
                        let commands = workspace.arrangement.group_selection(
                            &workspace.session,
                            &workspace.song,
                            ungroup,
                        );
                        if !commands.is_empty() {
                            actions
                                .push(Action::PanelCommands(workspace.session.stamp(), commands));
                        }
                    }
                }
                if !(transport_overflow_open
                    || project_control_focused && input.key_pressed(egui::Key::Space))
                    && shortcuts.consume(input, Play)
                {
                    actions.push(Action::PlayStop);
                }
                if !popup_open && input.focused {
                    if !(project_control_focused && input.key_pressed(egui::Key::Space))
                        && shortcuts.consume(input, PlayPause)
                    {
                        actions.push(Action::PlayPause);
                    }
                    if !(activation_focused && input.key_pressed(egui::Key::Enter))
                        && shortcuts.consume(input, Stop)
                    {
                        actions.push(Action::Stop);
                    }
                    if shortcuts.consume(input, Record) {
                        actions.push(Action::Recording(record::RecordingAction::Toggle));
                    }
                    if shortcuts.consume(input, Metronome) {
                        actions.push(Action::ToggleMetronome);
                    }
                }
                if shortcuts.consume(input, ZoomOut) {
                    workspace.arrangement.zoom_at(0.8, 0.0);
                }
                if shortcuts.consume(input, ZoomIn) {
                    workspace.arrangement.zoom_at(1.25, 0.0);
                }
            }
        });
        if let Some(popup) = rename_popup {
            egui::Popup::close_id(ctx, popup);
        }
        if !popup_open && !self.show_welcome && text_active.is_none() && !self.exit_approved {
            let triggered = ctx.input_mut(|input| {
                if !input.events.iter().any(|event| {
                    matches!(
                        event,
                        Event::Key {
                            pressed: true,
                            repeat: false,
                            ..
                        }
                    )
                }) {
                    return None;
                }
                palette::commands::CATALOG.iter().find_map(|&(id, ..)| {
                    (id.uses_command_key() && self.settings.current.consume(input, id))
                        .then_some(id)
                })
            });
            if let Some(id) = triggered
                && let Ok(action) = self.command_action(id, ctx, ctx.viewport_id())
            {
                actions.push(action);
            }
        }
        if !popup_open && !self.show_welcome && text_active.is_none() && self.workspace.is_some() {
            edit_grid::shortcuts(ctx, shortcuts, actions);
        }
        if clip_focused {
            ctx.input_mut(|input| self.settings.current.discard_replaced_clip_keys(input));
        }
        if actions.len() > prior_actions
            && let Some(id) = text_active
        {
            ctx.memory_mut(|memory| memory.surrender_focus(id));
        }
    }
}

const WINDOW_SHORTCUTS: [(settings::Shortcut, Action); 3] = [
    (settings::Shortcut::Redo, Action::Redo),
    (settings::Shortcut::Undo, Action::Undo),
    (settings::Shortcut::Home, Action::Seek(0.0)),
];

/// egui-winit swallows the press of a paste key and sends the system clipboard's text, so an
/// empty clipboard leaves only the key's release. NDMS's own clipboards still paste then.
#[derive(Default)]
struct PasteKey {
    /// The press since the last release, or the text sent for it, came through.
    seen: bool,
    /// The command key has been down with nothing pressed since, and Shift and Alt were not.
    alone: Option<bool>,
}

impl PasteKey {
    fn paste_without_text(&mut self, input: &mut egui::RawInput) {
        let mut index = 0;
        while let Some(event) = input.events.get(index) {
            match event {
                Event::Paste(_)
                | Event::Key {
                    key: egui::Key::V,
                    pressed: true,
                    ..
                } => self.seen = true,
                Event::Key {
                    key: egui::Key::V,
                    modifiers,
                    ..
                } => {
                    // The command key may be let go first.
                    let command = self.alone.take() == Some(true) || modifiers.command;
                    if !std::mem::take(&mut self.seen) && command {
                        input.events.insert(index, Event::Paste(String::new()));
                        index += 1;
                    }
                }
                Event::Key { pressed: true, .. }
                | Event::Text(_)
                | Event::Ime(_)
                | Event::WindowFocused(_) => self.alone = None,
                _ => {}
            }
            index += 1;
        }
        let held = input.modifiers;
        if held.command {
            self.alone = Some(self.alone.unwrap_or(true) && !held.shift && !held.alt);
        }
    }
}

/// Text input that ends without a composition is not input. X11 reports it with the next key.
fn holds_ime_input(event: &Event) -> bool {
    matches!(event, Event::Ime(input) if *input != ImeEvent::Disabled)
}

fn filter_ime_events(events: &mut Vec<Event>, focused: bool, composing: &mut bool) -> bool {
    let blocked = *composing || events.iter().any(holds_ime_input);
    if !blocked {
        return false;
    }
    for event in std::mem::take(events) {
        match &event {
            Event::Key {
                key: egui::Key::Enter | egui::Key::Escape | egui::Key::Space | egui::Key::Tab,
                pressed: true,
                ..
            } => continue,
            Event::Key { pressed: true, .. }
            | Event::Text(_)
            | Event::Copy
            | Event::Cut
            | Event::Paste(_)
                if *composing =>
            {
                continue;
            }
            Event::Ime(ImeEvent::Preedit(text)) => *composing = !text.is_empty(),
            Event::Ime(ImeEvent::Commit(_)) => *composing = false,
            Event::Ime(ImeEvent::Disabled) if *composing => {
                // egui-winit can send Disabled without an empty preedit to clear marked text.
                events.push(Event::Ime(ImeEvent::Preedit(String::new())));
                *composing = false;
            }
            _ => {}
        }
        events.push(event);
    }
    if !focused && *composing {
        events.extend([
            Event::Ime(ImeEvent::Preedit(String::new())),
            Event::Ime(ImeEvent::Disabled),
        ]);
        *composing = false;
    }
    blocked
}

fn focused_text(ctx: &Context) -> Option<egui::Id> {
    ctx.memory(|memory| memory.focused())
        .filter(|&id| egui::TextEdit::load_state(ctx, id).is_some())
}

impl WindowApp for Desktop {
    fn update_window(
        &mut self,
        ctx: &Context,
        previous: Option<f32>,
        storage: Option<&mut (dyn eframe::Storage + 'static)>,
    ) {
        if self.exit_approved {
            self.poll_shutdown(ctx);
            return;
        }
        self.settings.observe_graphics_startup_frame(ctx, previous);
        self.settings.sync_os_appearance(ctx);
        let appearance = self.settings.current.appearance_choices();
        let seen_version = self.settings.current.last_seen_version.clone();
        let last_check = self.settings.current.last_update_check;
        let automatic_checks = self.settings.current.automatic_update_checks;
        let showed_fps = self.settings.current.show_graphics_fps;
        let kept_listeners = self.settings.current.kept_listeners();
        let kept_remote = self.settings.current.remote_listener;
        let count_in_bars = self.recording.count_in_bars();
        self.settings.sample_graphics_frame_rate(ctx);
        let mut deferred = Vec::new();
        let close_requested = ctx.input(|input| input.viewport().close_requested());
        #[cfg(target_os = "macos")]
        let menu_requested = self
            .mac_quit
            .as_ref()
            .is_some_and(mac_quit::QuitMenu::take_request);
        #[cfg(not(target_os = "macos"))]
        let menu_requested = false;
        self.defer_quit(ctx, close_requested, menu_requested, &mut deferred);
        if self.startup.is_none() && !self.exit_approved {
            self.settings.updates.poll(ctx, &mut self.settings.current);
            if !self.settings.is_open() {
                self.settings.poll_languages(ctx);
            }
        }
        if let Some(launch) = &self.startup {
            if deferred.is_empty()
                && !self.exit_approved
                && ctx.input_mut(|input| {
                    self.settings.current.consume_file_command(
                        input,
                        settings::Shortcut::Quit,
                        false,
                    )
                })
            {
                deferred.push(Action::Transition(Transition::Quit));
            }
            if !deferred.is_empty() {
                for action in deferred {
                    self.dispatch(action, ctx);
                }
                return;
            }
            if self.exit_approved {
                return;
            }
            let Some(prepared) = launch.poll() else {
                launch.show(ctx, self.settings.current.ui_language(), &self.title);
                return;
            };
            let launch = self.startup.take().expect("polled startup");
            match prepared {
                Ok(prepared) => self.finish_startup(prepared, launch.state_root, ctx),
                Err(error) => {
                    self.finish_startup(
                        startup::Prepared {
                            recent: workspace_ui::RecentProjects::unchecked(launch.recent),
                            project: None,
                            unfinished: Vec::new(),
                        },
                        launch.state_root,
                        ctx,
                    );
                    self.error("Could not finish preparing startup", error);
                }
            }
            if self.notice.is_none()
                && let Some(message) = self.settings.graphics_recovery_notice()
            {
                self.status(message);
            }
        }
        if self.modal.is_none()
            && !self.unfinished_saves.is_empty()
            && !self.operation_modal_active()
            && !self.exit_approved
        {
            self.modal = Some(Modal::UnfinishedSaves(std::mem::take(
                &mut self.unfinished_saves,
            )));
        }
        if self.startup_notes_pending
            && self.modal.is_none()
            && !self.settings.is_open()
            && !self.operation_modal_active()
            && !self.exit_approved
            && deferred.is_empty()
        {
            self.startup_notes_pending = false;
            self.modal = workspace_ui::help::Dialog::startup(
                self.settings.current.last_seen_version.as_deref(),
            )
            .map(Modal::Help);
        }
        #[cfg(any(
            target_os = "macos",
            all(
                any(windows, target_os = "linux"),
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        ))]
        if !self.recording.capturing() && !self.strata_busy() && !self.exit_approved {
            let session = self.workspace.as_ref().map(|workspace| &workspace.session);
            self.device_editor
                .sync_hosted_loading(ctx, session, &mut self.playback);
        }
        self.device_editor.playhead = self.playback.beat;
        let recording_after_typing = self.tick(ctx);
        if self.exit_approved {
            return;
        }
        #[cfg(any(
            target_os = "macos",
            all(
                any(windows, target_os = "linux"),
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        ))]
        self.tick_live_plugin_moves(ctx);
        if self.recording.capturing() && !self.exit_approved {
            let session = self.workspace.as_ref().map(|workspace| &workspace.session);
            self.device_editor.poll_open_editor(ctx, session);
        }
        if !self.recording.capturing() && !self.strata_busy() && !self.exit_approved {
            if let Some(action) = self.device_editor.poll_custom_action() {
                let result = self.apply_custom_device_action(action, ctx);
                self.device_editor.receive_custom_notice(result);
            }
            self.poll_plugin_editor(ctx, &mut deferred);
            #[cfg(any(
                target_os = "macos",
                all(
                    any(windows, target_os = "linux"),
                    any(target_arch = "x86_64", target_arch = "aarch64")
                )
            ))]
            if let Some((request, binary)) = self.device_editor.take_rack_hosted_request(true) {
                deferred.push(Action::RackHosted(request, binary));
            }
        }
        let language = self.settings.preview().ui_language();
        let project = self
            .path()
            .map_or_else(|| language.text("Untitled").to_owned(), files::title);
        let title = window_chrome::native_title(&project);
        if title != self.title {
            ctx.send_viewport_cmd(ViewportCommand::Title(title.clone()));
            self.title = title;
        }
        let mut actions = Vec::new();
        self.shortcuts(ctx, &mut deferred);
        let drawn = self.workspace.as_ref().map(|w| w.session.stamp());
        actions.extend(midi_monitor::ports::prepare(
            ctx,
            &mut self.settings,
            self.workspace.as_ref().map(|workspace| &workspace.session),
            ndms_io::inventory,
        ));
        self.midi_monitor.prepare_hosted_card(
            ctx,
            self.workspace.as_ref().map(|workspace| &workspace.session),
        );
        self.prepare_script_midi_learn(ctx);
        self.publish_graph_recording(ctx);
        window_chrome::MAIN_CHROME.show(ctx, &project, &self.title, language, || {
            window_chrome::mac_zoom(ctx);
        });
        self.draw(ctx, &mut actions);
        if self.exit_approved {
            return;
        }
        if self.settings.current.show_graphics_fps != showed_fps {
            ctx.request_repaint();
        }
        self.record_parameter_drags(ctx);
        if let Some(edit) = self.device_editor.take_compare_edit() {
            actions.push(Action::DeviceEditorEdit(edit));
        }
        self.publish_parameter_latches(ctx);
        self.finish_frame_input(ctx, recording_after_typing);
        self.tool_keyboard_shortcuts(ctx, &mut deferred);
        actions.extend(deferred);
        self.dispatch_frame_actions(ctx, actions);
        if self.exit_approved {
            return;
        }
        self.finish_parameter_pointer(ctx);
        if let Some(request) = self.device_editor.effect_request.take()
            && let Err(error) = self.card_request(ctx, request)
        {
            self.error("Could not perform the device action", error);
        }
        self.follow_arm_selection(ctx);
        #[cfg(target_os = "macos")]
        if let Some(menu) = &self.mac_quit
            && menu.take_update_request(self.can_open_updates())
        {
            self.dispatch(Action::OpenUpdates { check: true }, ctx);
        }
        #[cfg(target_os = "macos")]
        self.update_menu_bar(ctx);
        if let Some(storage) = storage {
            let changed_count_in = self.recording.count_in_bars() != count_in_bars;
            if changed_count_in {
                self.settings.current.count_in_bars = self.recording.count_in_bars();
            }
            let changed_preferences = changed_count_in
                || self.settings.take_language_change()
                || self.settings.current.appearance_choices() != appearance
                || self.settings.current.last_seen_version != seen_version
                || self.settings.current.last_update_check != last_check
                || self.settings.current.automatic_update_checks != automatic_checks
                || self.settings.current.show_graphics_fps != showed_fps
                // Saved now, so a crash cannot turn a stopped listener back on.
                || self.settings.current.kept_listeners() != kept_listeners
                || self.settings.current.remote_listener != kept_remote;
            if changed_preferences {
                self.settings.current.count_in_bars = self.recording.count_in_bars();
                eframe::set_value(storage, "preferences", &self.settings.current);
            }
            let saved_profile = self.midi_monitor.save_pending_profile(storage);
            let saved_language_index = self.settings.save_language_index(storage);
            if self.playback.save_custom_approvals(storage)
                || saved_profile
                || changed_preferences
                || changed_count_in
                || saved_language_index
            {
                storage.flush();
            }
        }
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        {
            self.sync_mapped_session_sources();
            if let Some(workspace) = &self.workspace
                && let Err(error) = self.playback.flush_mapped_session(&workspace.session)
            {
                self.error("Session playback request failed", error);
            }
        }
        self.hold_parameter_latches();
        self.poll_panels(ctx);
        self.tick_project_save(ctx);
        if self.exit_approved {
            return;
        }
        let phone = self.held_phone_commands();
        if let Some(workspace) = &self.workspace {
            if drawn != Some(workspace.session.stamp()) && ctx.current_pass_index() == 0 {
                // Dispatch follows drawing. Rebuild the changed controls before presenting the frame.
                ctx.request_discard("project changed after drawing");
            }
            let mut previews = Vec::new();
            previews.extend_from_slice(self.scripts.mix_previews(&workspace.session));
            let mut effects = self.effect_touches(ctx, &workspace.session);
            // A live gesture wins while the user is touching that fader.
            if self.remote.running() {
                previews.extend(self.remote.mix_previews());
                connections::preview_commands(
                    &workspace.session,
                    &phone,
                    &mut previews,
                    &mut effects,
                );
            }
            if !self.device_editing_blocked() {
                previews.extend(mixer::map_mix_previews(ctx, workspace.session.stamp()));
            }
            let recorded_master_pan = self
                .parameter_recording
                .mix_previews(workspace.session.stamp(), &mut previews);
            let master_pan = mixer::take_master_pan_preview(ctx, workspace.session.stamp())
                .filter(|_| !self.device_editing_blocked());
            self.playback.apply_mix_previews(
                &workspace.session,
                &previews,
                recorded_master_pan.or(master_pan),
            );
            effects.extend(self.parameter_recording.effect_previews(&workspace.session));
            self.playback
                .apply_effect_parameter_previews(&workspace.session, &effects);
        }
        #[cfg(any(
            target_os = "macos",
            all(
                any(windows, target_os = "linux"),
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        ))]
        self.tick_binary_selection(ctx);
        self.dispatch_pending_aurora_import(ctx);
    }
}

impl eframe::App for Desktop {
    fn update(&mut self, ctx: &Context, frame: &mut eframe::Frame) {
        self.update_window(ctx, frame.info().cpu_usage, frame.storage_mut());
    }

    fn raw_input_hook(&mut self, _ctx: &Context, input: &mut egui::RawInput) {
        settings::keys::name_shifted_keys(&mut input.events);
        self.paste_key.paste_without_text(input);
        if input.viewport_id != egui::ViewportId::ROOT {
            return;
        }
        #[cfg(any(target_os = "macos", windows))]
        if midi_drop::locate_external_drop(_ctx, input) {
            self.error("Could not import MIDI", "The drop location is unavailable.");
        }
        self.observe_app_menu_input(_ctx, input);
        // egui handles focus keys before drawing widgets, so filter before that pass.
        self.ime_input = filter_ime_events(&mut input.events, input.focused, &mut self.ime_active);
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        if self.startup.is_none() {
            let recent: Vec<_> = self.recent.paths().collect();
            eframe::set_value(storage, "recent", &recent);
        }
        self.settings.current.dock_sizes.mixer_hidden = !self.show_mixer;
        self.settings.current.dock_sizes.mixer_floating = self.detached;
        self.settings.current.count_in_bars = self.recording.count_in_bars();
        self.settings.current.dock_sizes.scripts_shown = self.scripts_visible;
        self.settings.current.count_in_bars = self.recording.count_in_bars();
        eframe::set_value(storage, "preferences", &self.settings.current);
        self.settings.save_language_index(storage);
        eframe::set_value(
            storage,
            "loop_record_replace",
            &self.recording.loop_record_replace(),
        );
        self.palette_usage.save(storage);
        self.midi_monitor.save(storage);
        self.articulation.save(storage);
        self.playback.save_custom_approvals(storage);
        self.playback.save_audio_settings(storage);
        self.recording.save_input_device(storage);
    }

    fn on_exit(&mut self, _graphics: Option<&eframe::glow::Context>) {
        self.finish_shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    mod fullscreen;
    mod p22_views;
    mod recovery;
    mod split_fades;

    fn project_at(root: &Path) -> std::io::Result<PathBuf> {
        let path = root.join("Current.nota");
        std::fs::create_dir(&path)?;
        std::fs::write(
            path.join("project.json"),
            r#"{"formatVersion":39,"tracks":[{"type":0,"name":"Original","volume":0.5}],"transport":{"bpm":120}}"#,
        )?;
        Ok(path)
    }

    #[cfg(any(
        target_os = "linux",
        target_os = "macos",
        all(windows, target_pointer_width = "64")
    ))]
    #[test]
    fn a_song_with_a_link_that_cannot_move_plays_and_says_so_once() {
        let ctx = Context::default();
        let lane = |parameter| {
            serde_json::json!({"target":2,"deviceIndex":0,"paramIndex":parameter,
                "points":[{"beat":0,"value":0},{"beat":1,"value":1}]})
        };
        let document = |lanes: serde_json::Value| {
            ProjectDocument::new()
                .with_manifest(serde_json::json!({
                    "formatVersion":39,
                    "tracks":[{"type":0,"devices":[{"builtinKind":0}],"automation":lanes}]
                }))
                .unwrap()
        };
        let open = |lanes: serde_json::Value| {
            let mut app = Desktop::initialize_preferences(&ctx, None, Default::default(), None);
            app.workspace = Some(Workspace::new(document(lanes), &ctx, false));
            app
        };
        let prepare = |app: &mut Desktop| {
            let session = &app.workspace.as_ref().unwrap().session;
            app.playback
                .prepare_test_output(&ctx, session, None)
                .unwrap();
            let until = Instant::now() + Duration::from_secs(20);
            while app.playback.preparing {
                assert!(Instant::now() < until);
                app.tick(&ctx);
                std::thread::yield_now();
            }
            app.tick(&ctx);
            assert_eq!(app.playback.error, None);
            app.notice
                .take()
                .map(|notice| (notice.error, notice.message))
        };
        let quality = "Track 1, insert 1: Linear Quality does not move during playback. \
                       Its automation was skipped.";

        let mut app = open(serde_json::json!([lane(65)]));
        assert_eq!(prepare(&mut app), Some((false, quality.into())));
        assert_eq!(prepare(&mut app), None);

        let mut app = open(serde_json::json!([lane(65), lane(64), lane(500)]));
        let message = format!("{quality} 2 more links were skipped.");
        assert_eq!(prepare(&mut app), Some((false, message)));

        assert_eq!(prepare(&mut open(serde_json::json!([lane(7)]))), None);
        let mut app = open(serde_json::json!([lane(65)]));
        app.error("Saving failed", "disk full");
        let error = prepare(&mut app).unwrap();
        assert!(error.0 && error.1.contains("disk full"));
    }

    #[test]
    fn f2418_undo_and_redo_say_what_they_did() {
        let ctx = Context::default();
        let mut app = Desktop::empty(None, vec![]);
        app.replace(project_template::new(), &ctx);
        let track = app.workspace.as_ref().unwrap().session.track_id(0).unwrap();
        let mut after = |action| {
            app.dispatch(action, &ctx);
            app.notice
                .as_ref()
                .map(|notice| (notice.message.clone(), notice.error))
        };
        let said = |message: &str| Some((message.to_owned(), false));
        assert_eq!(after(Action::Undo), said("Nothing to undo"));
        assert_eq!(after(Action::Redo), said("Nothing to redo"));
        after(Action::Commands(vec![Command::SetVolume {
            track,
            value: 0.25,
        }]));
        assert_eq!(after(Action::Undo), said("Undo"));
        assert_eq!(after(Action::Redo), said("Redo"));
        assert_eq!(after(Action::Redo), said("Nothing to redo"));
    }

    #[test]
    fn arp_transfer_notice_follows_successful_single_and_batch_panel_actions() {
        let ctx = Context::default();
        let document = ProjectDocument::new()
            .with_manifest(serde_json::json!({
                "formatVersion":39,
                "tracks":[
                    {"type":1,"devices":[{"builtinKind":4}],
                     "midiEffects":[{"kind":0,"ccDestDevice":0,"ccDestParam":0},{"kind":4}]},
                    {"type":1}
                ]
            }))
            .unwrap();
        let mut app = Desktop::initialize_preferences(&ctx, None, Default::default(), None);
        app.workspace = Some(Workspace::new(document, &ctx, false));
        let session = &app.workspace.as_ref().unwrap().session;
        let stamp = session.stamp();
        let source = session.track_id(0).unwrap();
        let target = session.track_id(1).unwrap();
        let command = |index, copy| Command::MoveDeviceToTrack {
            device: session
                .device_id(source, ndms_session::DeviceKind::Midi, index)
                .unwrap(),
            track: target,
            index,
            copy,
        };
        let copy = vec![command(0, true)];
        let stale = vec![command(0, false)];
        let batch = vec![command(0, false), command(1, false)];
        app.dispatch(Action::PanelCommands(stamp, copy), &ctx);
        assert!(
            app.notice
                .as_ref()
                .is_some_and(|notice| !notice.error && notice.message.contains("Arp CC"))
        );
        app.dispatch(Action::PanelCommands(stamp, stale), &ctx);
        assert!(app.notice.as_ref().is_some_and(|notice| notice.error));

        let session = &mut app.workspace.as_mut().unwrap().session;
        session.undo(session.stamp()).unwrap();
        let stamp = session.stamp();
        app.dispatch(Action::PanelCommands(stamp, batch), &ctx);
        assert!(
            app.notice
                .as_ref()
                .is_some_and(|notice| !notice.error && notice.message.contains("Arp CC"))
        );
        assert_eq!(
            app.workspace
                .as_ref()
                .unwrap()
                .session
                .document()
                .manifest()["tracks"][1]["midiEffects"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
    }

    #[test]
    fn deleting_a_return_blocks_its_late_send_edit_and_undo_restores_focus() {
        let ctx = Context::default();
        let mut app = Desktop::initialize(&ctx, vec![], None, None, Default::default());
        let document = ProjectDocument::new()
            .with_manifest(serde_json::json!({
                "formatVersion": 39,
                "tracks": [
                    {"type": 0, "name": "Source", "sends": [0.75, 0, 0, 0]},
                    {"type": 2, "name": "Room", "returnIndex": 0, "devices": [{"builtinKind": 0}, {"builtinKind": 3}]},
                    {"type": 2, "name": "Echo", "returnIndex": 1}
                ]
            }))
            .unwrap();
        app.workspace = Some(Workspace::new(document, &ctx, false));
        let session = &app.workspace.as_ref().unwrap().session;
        let before = session.stamp();
        let source = session.track_id(0).unwrap();
        let room = session.track_id(1).unwrap();
        let echo = session.track_id(2).unwrap();
        app.dispatch(Action::SelectTrack(room), &ctx);
        let workspace = app.workspace.as_ref().unwrap();
        let focused = app.device_editor.controller_focus(
            &workspace.session,
            workspace.selected_track(),
            Some(1),
        );
        assert_eq!(focused["index"], 1);
        app.dispatch(
            Action::Commands(vec![Command::DeleteTrack { track: room }]),
            &ctx,
        );
        let workspace = app.workspace.as_ref().unwrap();
        assert_eq!(workspace.selected_track(), None);
        assert!(
            app.device_editor
                .controller_focus(&workspace.session, workspace.selected_track(), None)
                .is_null()
        );
        assert_eq!(workspace.session.track_id(1), Some(echo));
        assert_eq!(
            workspace.session.document().manifest()["tracks"][1]["returnIndex"],
            0
        );
        let after_delete = workspace.session.stamp();
        app.dispatch(
            Action::PanelCommands(
                before,
                vec![Command::SetSend {
                    track: source,
                    bus: 0,
                    value: 0.9,
                }],
            ),
            &ctx,
        );
        let workspace = app.workspace.as_ref().unwrap();
        assert_eq!(workspace.session.stamp(), after_delete);
        assert_eq!(
            workspace.session.document().manifest()["tracks"][0]["sends"][0],
            0.0
        );

        app.dispatch(Action::Undo, &ctx);
        let workspace = app.workspace.as_ref().unwrap();
        assert_eq!(workspace.selected_track(), Some(room));
        assert_eq!(
            app.device_editor.controller_focus(
                &workspace.session,
                workspace.selected_track(),
                None
            ),
            focused
        );
        assert_eq!(
            workspace.session.document().manifest()["tracks"][0]["sends"][0],
            0.75
        );

        app.dispatch(Action::Redo, &ctx);
        app.dispatch(Action::SelectTrack(echo), &ctx);
        app.dispatch(Action::Undo, &ctx);
        assert_eq!(app.workspace.as_ref().unwrap().selected_track(), Some(echo));
    }

    #[test]
    fn sample_policy_survives_project_changes_while_mcp_grants_expire()
    -> Result<(), Box<dyn std::error::Error>> {
        let fixture = tempfile::tempdir()?;
        let ctx = Context::default();
        let mut preferences = settings::Preferences::default();
        preferences.stream_wav = true;
        let source = project_at(fixture.path())?;
        let mut app = Desktop::initialize(&ctx, vec![], Some(source), None, preferences);
        for save_as in [true, false] {
            let workspace = app.workspace.as_ref().unwrap();
            assert!(workspace.assets.streaming());
            assert!(app.playback.hosted_plan(&workspace.session)?.streams_wav());
            app.mcp.allow_transport = true;
            app.mcp.port = 0;
            app.dispatch(Action::StartMcp, &ctx);
            let endpoint = app.mcp.server.as_ref().unwrap().local_addr();
            if save_as {
                assert!(app.save_to(&ctx, &fixture.path().join("Copy.nota"), false));
            } else {
                app.perform(Transition::New, &ctx);
            }
            assert!(app.mcp.server.is_none());
            assert!(!app.mcp.allow_transport);
            assert!(std::net::TcpStream::connect(endpoint).is_err());
        }
        assert!(app.workspace.as_ref().unwrap().assets.streaming());
        Ok(())
    }

    #[test]
    fn loopback_mcp_changes_the_displayed_session_and_stops_explicitly()
    -> Result<(), Box<dyn std::error::Error>> {
        use std::net::TcpStream;

        let fixture = tempfile::tempdir()?;
        let source = project_at(fixture.path())?;
        let ctx = Context::default();
        let mut app = Desktop::initialize(&ctx, vec![], Some(source), None, Default::default());
        assert!(app.mcp.server.is_none());
        app.mcp.port = 0;
        app.mcp.toolsets = "not-a-toolset".into();
        app.dispatch(Action::StartMcp, &ctx);
        assert!(app.mcp.server.is_none());
        assert!(app.mcp.error.is_some());
        app.mcp.toolsets = "mixer".into();
        app.dispatch(Action::StartMcp, &ctx);
        let endpoint = app.mcp.server.as_ref().expect("opt-in server").local_addr();
        assert!(endpoint.ip().is_loopback());
        let track = app.workspace.as_ref().unwrap().session.track_id(0).unwrap();
        let reply = crate::mcp_host::test_call(
            &mut app,
            &ctx,
            "set_track_volume",
            serde_json::json!({"trackId": track, "volume": 0.25}),
            |_| {},
        );
        assert_eq!(reply["result"]["isError"], false);
        assert_eq!(app.workspace.as_ref().unwrap().song.tracks[0].volume, 0.25);
        assert!(app.dirty());
        app.dispatch(Action::Undo, &ctx);
        assert_eq!(app.workspace.as_ref().unwrap().song.tracks[0].volume, 0.5);
        app.dispatch(Action::StopMcp, &ctx);
        assert!(app.mcp.server.is_none());
        assert!(TcpStream::connect_timeout(&endpoint, Duration::from_millis(150)).is_err());
        Ok(())
    }

    #[test]
    fn loopback_mcp_stop_disconnects_and_preserves_only_last_successful_listener_settings()
    -> Result<(), Box<dyn std::error::Error>> {
        use std::io::{ErrorKind, Read, Write};
        use std::net::{Ipv4Addr, TcpListener, TcpStream};

        struct Storage<'a>(&'a Path);

        impl eframe::Storage for Storage<'_> {
            fn get_string(&self, key: &str) -> Option<String> {
                std::fs::read_to_string(self.0.join(key)).ok()
            }

            fn set_string(&mut self, key: &str, value: String) {
                std::fs::write(self.0.join(key), value).unwrap();
            }

            fn flush(&mut self) {}
        }

        let fixture = tempfile::tempdir()?;
        let mut storage = Storage(fixture.path());
        std::fs::write(fixture.path().join("preferences"), "(classic:true)")?;
        let source = project_at(fixture.path())?;
        let ctx = Context::default();
        let reopen = || {
            Desktop::initialize(
                &ctx,
                vec![],
                Some(source.clone()),
                None,
                settings::Preferences::load(Some(&Storage(fixture.path()))),
            )
        };
        let mut app = reopen();
        assert!(app.settings.current.classic);
        assert!(app.mcp.server.is_none());
        // Nota Settings.cs 192 starts with 3900. Without a selection the pinned server offers its
        // whole catalog (McpToolsets.cs:39-43).
        assert_eq!((app.mcp.port, app.mcp.toolsets.as_str()), (3900, "all"));

        let fixed_port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?
            .local_addr()?
            .port();
        for (port, toolsets) in [(fixed_port, "mixer"), (0, "core, mixer")] {
            app.mcp.port = port;
            app.mcp.toolsets = toolsets.into();
            app.mcp.allow_transport = true;
            app.dispatch(Action::StartMcp, &ctx);
            let endpoint = app.mcp.server.as_ref().expect("opt-in server").local_addr();
            assert_eq!(endpoint.ip(), std::net::IpAddr::V4(Ipv4Addr::LOCALHOST));
            if port != 0 {
                assert_eq!(endpoint.port(), port);
            }

            eframe::App::save(&mut app, &mut storage);
            let restored = reopen();
            assert!(restored.mcp.server.is_none());
            assert!(!restored.mcp.allow_transport);
            assert_eq!(
                (restored.mcp.port, restored.mcp.toolsets.as_str()),
                (port, toolsets)
            );

            // Wait for the server to accept the request while withholding its body. The server
            // answers a body that is three seconds late, so stop it at once.
            let timeout = Duration::from_secs(3);
            let mut connection = TcpStream::connect_timeout(&endpoint, timeout)?;
            connection.set_read_timeout(Some(timeout))?;
            write!(
                connection,
                "POST /mcp HTTP/1.1\r\nHost: {endpoint}\r\nContent-Type: application/json\r\nExpect: 100-continue\r\nContent-Length: 2\r\n\r\n"
            )?;
            let mut continued = [0; b"HTTP/1.1 100 Continue\r\n\r\n".len()];
            connection.read_exact(&mut continued)?;
            assert_eq!(&continued, b"HTTP/1.1 100 Continue\r\n\r\n");

            app.dispatch(Action::StopMcp, &ctx);
            assert!(app.mcp.server.is_none());
            assert!(!app.mcp.allow_transport);
            assert_eq!((app.mcp.port, app.mcp.toolsets.as_str()), (port, toolsets));
            match connection.read(&mut [0; 1]) {
                Ok(0) => {}
                Err(error) if error.kind() == ErrorKind::ConnectionReset => {}
                result => panic!("expected the in-flight connection to close, got {result:?}"),
            }
            assert_eq!(
                TcpStream::connect_timeout(&endpoint, timeout)
                    .unwrap_err()
                    .kind(),
                ErrorKind::ConnectionRefused
            );

            let occupied = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
            app.mcp.port = occupied.local_addr()?.port();
            app.mcp.toolsets = "all".into();
            app.dispatch(Action::StartMcp, &ctx);
            assert!(app.mcp.server.is_none());
            assert!(app.mcp.error.is_some());
            app.mcp.port = 0;
            app.mcp.toolsets = "not-a-toolset".into();
            app.dispatch(Action::StartMcp, &ctx);
            assert!(app.mcp.server.is_none());
            assert!(app.mcp.error.is_some());

            eframe::App::save(&mut app, &mut storage);
            app = reopen();
            assert_eq!((app.mcp.port, app.mcp.toolsets.as_str()), (port, toolsets));
            assert!(app.settings.current.classic);
            assert!(app.mcp.server.is_none());
            assert!(!app.mcp.allow_transport);
            assert_eq!(
                TcpStream::connect_timeout(&endpoint, timeout)
                    .unwrap_err()
                    .kind(),
                ErrorKind::ConnectionRefused
            );
        }
        Ok(())
    }

    #[test]
    fn loopback_mcp_transport_requires_opt_in_and_seeks_the_desktop_playhead()
    -> Result<(), Box<dyn std::error::Error>> {
        let fixture = tempfile::tempdir()?;
        let source = project_at(fixture.path())?;
        let ctx = Context::default();
        let mut app = Desktop::initialize(&ctx, vec![], Some(source), None, Default::default());
        app.mcp.port = 0;
        let call = |app: &mut Desktop, name: &'static str, arguments: serde_json::Value| {
            crate::mcp_host::test_call(app, &ctx, name, arguments, |_| {})
        };

        app.dispatch(Action::StartMcp, &ctx);
        let denied = call(&mut app, "seek", serde_json::json!({"beat": 7.5}));
        assert_ne!(denied["result"]["isError"], false);
        assert_eq!(app.playback.beat, 0.0);
        app.dispatch(Action::StopMcp, &ctx);
        app.mcp.allow_transport = true;
        app.dispatch(Action::StartMcp, &ctx);
        let seek = call(&mut app, "seek", serde_json::json!({"beat": 7.5}));
        assert_eq!(seek["result"]["isError"], false);
        assert_eq!(app.playback.beat, 7.5);
        assert!(!app.playback.playing);
        app.playback.playing = true;
        app.playback.beat = 9.25;
        let first_stop = call(&mut app, "stop", serde_json::json!({}));
        assert_eq!(first_stop["result"]["isError"], false);
        assert_eq!(app.playback.beat, 7.5);
        assert!(!app.playback.playing);
        // The tool stops the engine, which stays at its anchor (Transport.h:41).
        let stop = call(&mut app, "stop", serde_json::json!({}));
        assert_eq!(stop["result"]["isError"], false);
        assert_eq!(app.playback.beat, 7.5);
        // Nota plays an empty project too (TransportViewModel.cs 299-303).
        #[cfg(target_os = "linux")]
        {
            app.playback.use_silent_test_route();
            let play = call(&mut app, "play", serde_json::json!({}));
            assert_eq!(play["result"]["isError"], false);
            let deadline = Instant::now() + Duration::from_secs(4);
            while !app.playback.playing && Instant::now() < deadline {
                app.tick_mcp(&ctx);
                app.tick(&ctx);
                std::thread::sleep(Duration::from_millis(2));
            }
            assert!(app.playback.playing, "{:?}", app.playback.error);
        }
        assert!(!app.dirty());
        Ok(())
    }

    #[test]
    fn export_job_defers_project_replacement_and_preserves_existing_destination()
    -> Result<(), Box<dyn std::error::Error>> {
        let fixture = tempfile::tempdir()?;
        let source = project_at(fixture.path())?;
        let target = fixture.path().join("Existing.wav");
        let ctx = Context::default();
        let mut app =
            Desktop::initialize(&ctx, vec![], Some(source.clone()), None, Default::default());
        std::fs::write(&target, b"existing export")?;
        let workspace = app.workspace.as_ref().unwrap();
        app.export = Some(files::ExportJob::start(
            &ctx,
            workspace.session.document(),
            target.clone(),
            files::ExportMode::Mix,
            ExportOptions::default(),
            None,
        )?);
        app.dispatch(Action::Transition(Transition::New), &ctx);
        assert_eq!(app.path(), Some(source.canonicalize()?.as_path()));
        let Some(Modal::ExportBeforeTransition(transition)) = app.modal.take() else {
            panic!("transition must defer during an export")
        };
        app.cancel_export(Some(transition));
        let deadline = Instant::now() + Duration::from_secs(3);
        while app.export.is_some() && Instant::now() < deadline {
            app.tick_export(&ctx);
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(app.export.is_none());
        assert!(app.path().is_none());
        assert_eq!(std::fs::read(target)?, b"existing export");
        Ok(())
    }

    #[test]
    fn edit_menu_pastes_at_the_playhead_and_undo_preserves_the_source()
    -> Result<(), Box<dyn std::error::Error>> {
        use arrangement::ClipClipboardAction::{Copy, Paste};

        let fixture = tempfile::tempdir()?;
        let source = project_at(fixture.path())?;
        std::fs::write(
            source.join("project.json"),
            r#"{"formatVersion":39,"transport":{"bpm":120},"tracks":[{"type":1,
                "midiClips":[{"startBeat":0,"lengthBeats":4,"notes":[]}]}]}"#,
        )?;
        let ctx = Context::default();
        let mut app = Desktop::initialize(&ctx, vec![], Some(source), None, Default::default());
        let workspace = app.workspace.as_mut().unwrap();
        workspace.arrangement.selection.as_mut().unwrap().clip = Some(0);
        app.dispatch(Action::ClipClipboard(Copy), &ctx);
        assert!(!app.dirty());
        app.dispatch(Action::Seek(8.0), &ctx);
        app.dispatch(Action::ClipClipboard(Paste), &ctx);
        let clips = &app.workspace.as_ref().unwrap().song.tracks[0].clips;
        assert_eq!(clips.len(), 2);
        assert_eq!(clips[1].start, 8.0);
        app.dispatch(Action::Undo, &ctx);
        let clips = &app.workspace.as_ref().unwrap().song.tracks[0].clips;
        assert_eq!(clips.len(), 1);
        assert_eq!(clips[0].start, 0.0);
        Ok(())
    }

    #[test]
    fn save_as_reopens_the_new_gain_and_preserves_undo() -> Result<(), Box<dyn std::error::Error>> {
        let fixture = tempfile::tempdir()?;
        let source = project_at(fixture.path())?;
        let destination = fixture.path().join("Copy.nota");
        let ctx = Context::default();
        let mut app =
            Desktop::initialize(&ctx, vec![], Some(source.clone()), None, Default::default());
        let track = app.workspace.as_ref().unwrap().session.track_id(0).unwrap();
        app.dispatch(
            Action::Commands(vec![Command::SetVolume { track, value: 0.25 }]),
            &ctx,
        );

        assert!(app.save_to(&ctx, &destination, false));
        assert!(!app.dirty());
        let original = ProjectDocument::open(&source)?;
        assert_eq!(original.manifest()["tracks"][0]["volume"], 0.5);
        app.dispatch(Action::Undo, &ctx);
        assert_eq!(app.workspace.as_ref().unwrap().song.tracks[0].volume, 0.5);
        assert!(app.dirty());

        app.perform(Transition::Open(destination), &ctx);
        assert_eq!(app.workspace.as_ref().unwrap().song.tracks[0].volume, 0.25);
        assert!(!app.dirty());
        Ok(())
    }

    #[test]
    fn dirty_desktop_snapshot_recovers_to_a_new_bundle() -> Result<(), Box<dyn std::error::Error>> {
        let fixture = tempfile::tempdir()?;
        let source = project_at(fixture.path())?;
        let state = fixture.path().join("state");
        let ctx = Context::default();
        let mut app = Desktop::initialize(
            &ctx,
            vec![],
            Some(source.clone()),
            Some(state.clone()),
            Default::default(),
        );
        let track = app.workspace.as_ref().unwrap().session.track_id(0).unwrap();
        app.dispatch(
            Action::Commands(vec![Command::SetVolume { track, value: 0.25 }]),
            &ctx,
        );
        app.autosave_at = Some(Instant::now());
        app.tick(&ctx);
        assert!(app.dirty());
        drop(app);

        let mut reopened = Desktop::initialize(&ctx, vec![], None, Some(state), Default::default());
        assert!(matches!(reopened.modal.take(), Some(Modal::Recovery)));
        let destination = fixture.path().join("Recovered.nota");
        reopened.dispatch(
            Action::Transition(Transition::Restore(destination.clone())),
            &ctx,
        );
        assert!(reopened.recovery_offer.is_none());
        assert!(reopened.dirty());
        assert!(reopened.autosave_at.is_some());
        assert!(!reopened.workspace.as_ref().unwrap().session.can_undo());
        let track = reopened
            .workspace
            .as_ref()
            .unwrap()
            .session
            .track_id(0)
            .unwrap();
        reopened.dispatch(
            Action::Commands(vec![Command::SetVolume { track, value: 0.75 }]),
            &ctx,
        );
        reopened.dispatch(Action::Undo, &ctx);
        assert!(reopened.dirty());
        assert!(reopened.save_to(&ctx, &fixture.path().join("Accepted.nota"), false));
        assert!(!reopened.dirty());
        assert_eq!(
            reopened.workspace.as_ref().unwrap().song.tracks[0].volume,
            0.25
        );
        assert_eq!(
            ProjectDocument::open(&destination)?.manifest()["tracks"][0]["volume"],
            0.25
        );
        assert_eq!(
            ProjectDocument::open(&source)?.manifest()["tracks"][0]["volume"],
            0.5
        );
        Ok(())
    }

    #[test]
    fn translation_pack_restart_waits_for_unsaved_project_decision() {
        let ctx = Context::default();
        let mut app = Desktop::empty(None, Vec::new());
        app.workspace = Some(Workspace::new(ProjectDocument::new(), &ctx, false));
        app.workspace.as_mut().unwrap().session.mark_recovered();
        app.request_transition(
            Transition::RestartSettings(settings::Restart::Language),
            &ctx,
        );

        assert!(!app.exit_approved);
        assert!(app.restart.borrow().is_none());
        let Some(Modal::Changes(
            transition @ Transition::RestartSettings(settings::Restart::Language),
        )) = app.modal.take()
        else {
            panic!("restart must wait for unsaved project changes");
        };

        app.perform(transition, &ctx);
        assert!(app.exit_approved);
        assert!(app.restart.borrow().is_some());
        let output = ctx.run(egui::RawInput::default(), |_| {});
        assert!(
            output.viewport_output[&egui::ViewportId::ROOT]
                .commands
                .contains(&ViewportCommand::Close)
        );
    }

    #[test]
    fn native_quit_and_window_close_require_an_explicit_dirty_decision()
    -> Result<(), Box<dyn std::error::Error>> {
        let fixture = tempfile::tempdir()?;
        let source = project_at(fixture.path())?;
        let destination = fixture.path().join("Saved at quit.nota");
        let state = fixture.path().join("state");
        let ctx = Context::default();
        let mut app = Desktop::initialize(
            &ctx,
            vec![],
            Some(source),
            Some(state.clone()),
            Default::default(),
        );
        app.detached = true;
        let track = app.workspace.as_ref().unwrap().session.track_id(0).unwrap();
        app.dispatch(
            Action::Commands(vec![Command::SetVolume { track, value: 0.25 }]),
            &ctx,
        );
        app.modal = workspace_ui::help::Dialog::startup(None).map(Modal::Help);
        assert!(app.modal.is_some());
        let mut intents = Vec::new();
        app.defer_quit(&ctx, false, true, &mut intents);
        app.dispatch(intents.pop().expect("native Quit request"), &ctx);
        let root = egui::ViewportId::ROOT;
        let frame = ctx.run(egui::RawInput::default(), |_| {});
        assert!(
            frame.viewport_output[&root]
                .commands
                .contains(&ViewportCommand::Focus)
        );
        assert!(
            !frame.viewport_output[&root]
                .commands
                .contains(&ViewportCommand::Close)
        );
        assert!(matches!(app.modal, Some(Modal::Changes(Transition::Quit))));

        app.defer_quit(&ctx, true, true, &mut intents);
        let frame = ctx.run(egui::RawInput::default(), |_| {});
        assert!(
            frame.viewport_output[&root]
                .commands
                .contains(&ViewportCommand::CancelClose)
        );
        assert!(intents.is_empty());

        let Some(Modal::Changes(transition)) = app.modal.take() else {
            unreachable!()
        };
        app.finish_save_transition(transition, false, &ctx);
        assert!(matches!(app.modal, Some(Modal::Changes(Transition::Quit))));
        assert!(!app.exit_approved);
        assert_eq!(app.workspace.as_ref().unwrap().song.tracks[0].volume, 0.25);

        let Some(Modal::Changes(transition)) = app.modal.take() else {
            unreachable!()
        };
        let saved = app.save_to(&ctx, &destination, false);
        assert!(saved);
        let workspace = app.workspace.as_ref().unwrap();
        assert!(
            !app.recovery
                .as_mut()
                .unwrap()
                .autosave(workspace.session.document(), workspace.path())?,
            "Save As must have already captured the current copy"
        );
        app.finish_save_transition(transition, saved, &ctx);
        assert!(app.exit_approved);
        assert!(!app.dirty());
        assert_eq!(
            ProjectDocument::open(&destination)?.manifest()["tracks"][0]["volume"],
            0.25
        );
        let frame = ctx.run(egui::RawInput::default(), |_| {});
        assert!(
            frame.viewport_output[&root]
                .commands
                .contains(&ViewportCommand::Close)
        );
        eframe::App::on_exit(&mut app, None);
        drop(app);
        assert!(
            RecoveryStore::new(&state.join("recovery"))
                .discover()?
                .is_none()
        );
        Ok(())
    }

    #[test]
    fn unexpected_graceful_exit_preserves_dirty_work_before_the_autosave_interval()
    -> Result<(), Box<dyn std::error::Error>> {
        let fixture = tempfile::tempdir()?;
        let source = project_at(fixture.path())?;
        let state = fixture.path().join("state");
        let ctx = Context::default();
        let mut app = Desktop::initialize(
            &ctx,
            vec![],
            Some(source),
            Some(state.clone()),
            Default::default(),
        );
        let track = app.workspace.as_ref().unwrap().session.track_id(0).unwrap();
        app.dispatch(
            Action::Commands(vec![Command::SetVolume { track, value: 0.25 }]),
            &ctx,
        );
        eframe::App::on_exit(&mut app, None);
        drop(app);
        let snapshot = RecoveryStore::new(&state.join("recovery"))
            .discover()?
            .expect("unsaved work snapshot");
        assert_eq!(
            ProjectDocument::open(snapshot.bundle_path())?.manifest()["tracks"][0]["volume"],
            0.25
        );
        Ok(())
    }

    #[test]
    fn the_frame_that_accepts_a_mute_click_already_shows_the_new_value()
    -> Result<(), Box<dyn std::error::Error>> {
        use egui::accesskit::Toggled;

        let fixture = tempfile::tempdir()?;
        let source = project_at(fixture.path())?;
        let ctx = Context::default();
        ctx.enable_accesskit();
        let mut app = Desktop::initialize(&ctx, vec![], Some(source), None, Default::default());
        app.show_mixer = true;
        let mut frame = |events| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 800.0),
                )),
                events,
                ..Default::default()
            };
            let output = ctx.run(input, |ctx| {
                eframe::App::update(&mut app, ctx, &mut eframe::Frame::_new_kittest());
            });
            output
                .platform_output
                .accesskit_update
                .unwrap()
                .nodes
                .into_iter()
                .find(|(_, node)| node.label() == Some("Mute Original"))
                .unwrap()
                .1
        };
        let bounds = frame(vec![]).bounds().unwrap();
        let pos = egui::pos2(
            ((bounds.x0 + bounds.x1) / 2.0) as f32,
            ((bounds.y0 + bounds.y1) / 2.0) as f32,
        );
        let click = |pressed| Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        assert_eq!(
            frame(vec![Event::PointerMoved(pos), click(true)]).toggled(),
            Some(Toggled::False)
        );
        assert_eq!(frame(vec![click(false)]).toggled(), Some(Toggled::True));
        assert_eq!(frame(vec![]).toggled(), Some(Toggled::True));
        app.dispatch(Action::Undo, &ctx);
        assert!(app.dirty());
        assert!(app.workspace.as_ref().unwrap().song.tracks[0].mute);
        assert!(!app.workspace.as_ref().unwrap().session.can_undo());
        Ok(())
    }

    #[test]
    fn compact_mixer_places_named_gain_and_pan_on_separate_rows()
    -> Result<(), Box<dyn std::error::Error>> {
        let fixture = tempfile::tempdir()?;
        let source = project_at(fixture.path())?;
        let ctx = Context::default();
        ctx.enable_accesskit();
        let mut app = Desktop::initialize(&ctx, vec![], Some(source), None, Default::default());
        app.show_mixer = true;
        let frame = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(940.0, 620.0),
                )),
                ..Default::default()
            },
            |ctx| app.draw(ctx, &mut Vec::new()),
        );
        let tree = frame
            .platform_output
            .accesskit_update
            .expect("enabled AX tree");
        let bounds = |label| {
            tree.nodes
                .iter()
                .find_map(|(_, node)| {
                    (node.label() == Some(label))
                        .then_some(node.bounds())
                        .flatten()
                })
                .expect("named mixer control with bounds")
        };
        let gain = bounds("Original gain, linear multiplier");
        let pan = bounds("Original pan, left to right");
        let mute = bounds("Mute Original");
        assert!(
            gain.y1 <= pan.y0,
            "gain {gain:?} and pan {pan:?} must not overlap"
        );
        assert!(
            pan.y1 <= mute.y0,
            "pan {pan:?} and mute {mute:?} must not overlap"
        );
        assert!(gain.x0 >= 0.0 && pan.x1 < 940.0 && mute.y1 < 590.0);
        Ok(())
    }

    #[test]
    fn open_failure_preserves_the_current_project_and_edit_history()
    -> Result<(), Box<dyn std::error::Error>> {
        let fixture = tempfile::tempdir()?;
        let original = project_at(fixture.path())?;
        let future = fixture.path().join("Future.nota");
        let corrupt = fixture.path().join("Corrupt.nota");
        for directory in [&future, &corrupt] {
            std::fs::create_dir(directory)?;
        }
        std::fs::write(future.join("project.json"), r#"{"formatVersion":40}"#)?;
        std::fs::write(corrupt.join("project.json"), b"{broken")?;

        let ctx = Context::default();
        let mut app = Desktop::initialize(
            &ctx,
            vec![],
            Some(original.clone()),
            None,
            Default::default(),
        );
        let track = app.workspace.as_ref().unwrap().session.track_id(0).unwrap();
        app.dispatch(
            Action::Commands(vec![Command::SetVolume { track, value: 0.25 }]),
            &ctx,
        );
        app.dispatch(
            Action::Commands(vec![Command::SetPan { track, value: 0.5 }]),
            &ctx,
        );
        app.dispatch(Action::Undo, &ctx);
        let expected = app.workspace.as_ref().unwrap().session.stamp();

        for bad_bundle in [future, corrupt] {
            app.dispatch(Action::Transition(Transition::Open(bad_bundle)), &ctx);
            let Some(Modal::Changes(transition @ Transition::Open(_))) = app.modal.take() else {
                panic!("opening another bundle must offer to save or discard edits");
            };
            app.perform(transition, &ctx);
            let workspace = app.workspace.as_ref().unwrap();
            assert_eq!(
                workspace.session.document().root(),
                original.canonicalize()?
            );
            assert_eq!(workspace.session.stamp(), expected);
            assert_eq!(workspace.song.tracks[0].volume, 0.25);
            assert_eq!(workspace.song.tracks[0].pan, 0.0);
            assert!(workspace.session.is_dirty());
            assert!(workspace.session.can_undo());
            assert!(workspace.session.can_redo());
            assert!(app.notice.as_ref().is_some_and(|notice| notice.error));
        }
        app.dispatch(Action::Redo, &ctx);
        assert_eq!(app.workspace.as_ref().unwrap().song.tracks[0].pan, 0.5);
        Ok(())
    }
}
